//! The sample shop's catalogue, its texts and how it sells, written with the
//! commands a back office writes a real shop with: what a command refuses
//! there it refuses here, and what the subscription makes of the events is
//! what a page reads.
//!
//! The shop is in French, the first language of the base, and reads in
//! English too: some things are worded there and some are not, as in a shop
//! being translated, so both a worded page and one that falls back show.

use evento::Evento;
use timada_catalog::{
    AddImage, CategoryQuestion, CreateCategory, CreateProduct, DefineVariant, DeliveryDays,
    Identify, Market, OptionSelection, PriceBasis, PriceEnding, SAME_PRICE_BPS, TranslationKind,
    TranslationText, WorkedPrices,
};
use timada_orders::{NewShippingMethod, PaymentSetup, ReturnTerms};
use timada_pages::{
    AddArticleImage, CreateArticle, CreatePage, NewAnnouncement, NewsletterPopupSettings, TextKind,
    TextTranslation,
};

use super::picture::drawn;
use super::{
    ACTOR, CURRENCY, MARKET_COUNTRY, MARKET_CURRENCY, Preview, SampleArticles, SampleCategories,
    SampleInEnglish, SampleProducts, now,
};

/// What a euro of the shop's prices is worth in the market's currency, in
/// millionths: a rate fixed here, as a preview reads none.
const MARKET_RATE_MICROS: u64 = 860_000;

/// The promo code that takes 10 % off, and one that stopped doing so.
pub(crate) const DISCOUNT_CODE: &str = "BIENVENUE10";
pub(crate) const LAPSED_CODE: &str = "ETE2020";

/// What a search finds several products by, and what it finds none by.
pub(crate) const SEARCH: &str = "bougie";
pub(crate) const SEARCH_NONE: &str = "zzzz";

const DAY: u64 = 24 * 60 * 60;

/// Something of the sample shop a cart can hold.
#[derive(Debug, Clone)]
pub(crate) struct Sold {
    pub product_id: String,
    pub variant_id: Option<String>,
    pub name: &'static str,
    /// The variant's values, as the shop shows them.
    pub label: Option<&'static str>,
    pub cents: u64,
}

/// What the sample sales are made of.
pub(crate) struct Shop {
    /// How many products are on sale.
    pub published: usize,
    pub products: SampleProducts,
    pub categories: SampleCategories,
    pub articles: SampleArticles,
    pub in_english: SampleInEnglish,
    pub mug: Sold,
    /// The lamp in brass, large: a variant with a picture of its own.
    pub lamp: Sold,
    pub blanket: Sold,
    pub notebook: Sold,
    pub candles: Sold,
    /// On sale for now: [`super::sales`] takes it off once a cart holds it.
    pub discontinued: Sold,
    pub shipping_method: String,
    pub discount_id: String,
}

/// A product to write.
#[derive(Default)]
struct Spec<'a> {
    name: &'a str,
    slug: &'a str,
    description: &'a str,
    cents: Option<u64>,
    /// The price a reduction is announced against.
    was_cents: Option<u64>,
    /// Each picture: its tint, its width and its height.
    pictures: &'a [(u16, u32, u32)],
    facts: &'a [(&'a str, &'a str)],
    categories: &'a [&'a str],
    /// What is on the shelf; `None` for a product the shop does not count.
    stock: Option<u32>,
    delivery: Option<(u16, u16)>,
    brand: Option<&'a str>,
}

struct Writer<'a> {
    catalog: timada_catalog::Command<Evento>,
    pages: timada_pages::Command<Evento>,
    orders: timada_orders::Command<Evento>,
    discounts: timada_discounts::Command<Evento>,
    executor: &'a Evento,
    /// Tells two pictures of the same look apart.
    drawn: std::cell::Cell<u32>,
    /// Every product written, by id: what a country priced apart is
    /// priced over.
    written: std::cell::RefCell<Vec<String>>,
}

impl Writer<'_> {
    fn picture(&self, (hue, width, height): (u16, u32, u32)) -> (String, timada_core::Picture) {
        let n = self.drawn.get();
        self.drawn.set(n + 1);
        drawn(hue, width, height, n)
    }

    /// Writes the product as a draft, everything but its price and its
    /// place on sale: its id and the ids of its pictures.
    async fn draft(&self, spec: &Spec<'_>) -> anyhow::Result<(String, Vec<String>)> {
        let id = self
            .catalog
            .create_product(
                ACTOR,
                CreateProduct {
                    name: spec.name.to_owned(),
                    slug: Some(spec.slug.to_owned()),
                },
            )
            .await?
            .id;
        self.written.borrow_mut().push(id.clone());
        if !spec.description.is_empty() {
            self.catalog
                .describe_product(ACTOR, &id, spec.description)
                .await?;
        }
        let mut images = Vec::new();
        for (n, look) in spec.pictures.iter().enumerate() {
            let (image_id, picture) = self.picture(*look);
            self.catalog
                .add_image(
                    ACTOR,
                    &id,
                    AddImage {
                        image_id: image_id.clone(),
                        picture,
                        alt: format!("{}, vue {}", spec.name, n + 1),
                    },
                )
                .await?;
            images.push(image_id);
        }
        for (name, value) in spec.facts {
            self.catalog.set_attribute(ACTOR, &id, name, value).await?;
        }
        for category in spec.categories {
            self.catalog
                .categorize_product(ACTOR, &id, category)
                .await?;
        }
        if let Some((min, max)) = spec.delivery {
            self.catalog
                .set_product_delivery_days(ACTOR, &id, Some(DeliveryDays::new(min, max)?))
                .await?;
        }
        if let Some(brand) = spec.brand {
            self.catalog
                .identify_product(
                    ACTOR,
                    &id,
                    Identify {
                        brand: Some(brand.to_owned()),
                        ..Default::default()
                    },
                )
                .await?;
        }
        Ok((id, images))
    }

    /// Writes a product sold as it is, and puts it on sale: its id.
    async fn product(&self, spec: Spec<'_>) -> anyhow::Result<String> {
        let (id, _) = self.draft(&spec).await?;
        let cents = spec.cents.unwrap_or(1000);
        // A reduction is measured from a price the product was really on
        // sale at: it goes on sale at that one first.
        self.catalog
            .price_product(ACTOR, &id, spec.was_cents.unwrap_or(cents), CURRENCY)
            .await?;
        self.catalog.publish_product(ACTOR, &id).await?;
        if let Some(was) = spec.was_cents {
            self.catalog
                .price_product(ACTOR, &id, cents, CURRENCY)
                .await?;
            self.catalog
                .set_compare_at(ACTOR, &id, None, Some(was))
                .await?;
        }
        if let Some(stock) = spec.stock {
            self.catalog.set_stock(ACTOR, &id, None, stock).await?;
        }
        Ok(id)
    }

    async fn category(
        &self,
        name: &str,
        slug: &str,
        parent: Option<&str>,
        description: &str,
    ) -> anyhow::Result<String> {
        let id = self
            .catalog
            .create_category(
                ACTOR,
                CreateCategory {
                    name: name.to_owned(),
                    slug: Some(slug.to_owned()),
                    parent_id: parent.map(str::to_owned),
                },
            )
            .await?
            .id;
        if !description.is_empty() {
            self.catalog
                .describe_category(ACTOR, &id, description)
                .await?;
        }
        Ok(id)
    }
}

pub(crate) async fn write(executor: &Evento, preview: &Preview) -> anyhow::Result<Shop> {
    let w = Writer {
        catalog: timada_catalog::Command::unscoped(executor.clone()),
        pages: timada_pages::Command::unscoped(executor.clone()),
        orders: timada_orders::Command::unscoped(executor.clone()),
        discounts: timada_discounts::Command::unscoped(executor.clone()),
        executor,
        drawn: std::cell::Cell::new(0),
        written: std::cell::RefCell::new(Vec::new()),
    };

    // English, which part of the shop is translated in, then the other
    // languages a host may have words for: it serves the ones it speaks.
    // And English as the United Kingdom reads it, which says one thing its
    // own way.
    w.pages
        .set_languages(
            ACTOR,
            "fr",
            &["en", "en-gb", "de", "nl", "it", "es"].map(str::to_owned),
        )
        .await?;

    // The categories: a parent with its two children, one on its own and
    // one nothing is filed under.
    let home = w
        .category(
            "Maison",
            "maison",
            None,
            "Tout pour la table, le salon et les soirées d'hiver.",
        )
        .await?;
    let kitchen = w
        .category(
            "Cuisine",
            "cuisine",
            Some(&home),
            "La vaisselle et les ustensiles de tous les jours.",
        )
        .await?;
    let decoration = w
        .category(
            "Décoration",
            "decoration",
            Some(&home),
            "Bougies, vases et luminaires.",
        )
        .await?;
    let stationery = w
        .category(
            "Papeterie",
            "papeterie",
            None,
            "Carnets, crayons et de quoi écrire.",
        )
        .await?;
    w.category("Jardin", "jardin", None, "Bientôt disponible.")
        .await?;
    w.catalog
        .write_category_body(
            ACTOR,
            &home,
            "## Bien choisir\n\nUn objet du quotidien se choisit pour **durer** : une matière \
             que l'on aime toucher, une forme simple, une couleur qui ne lasse pas.\n\n\
             - Le grès se lave au lave-vaisselle.\n- La laine s'aère plutôt qu'elle ne se \
             lave.\n- Le laiton se patine avec le temps.\n\n## L'entretien\n\nUn chiffon doux \
             et un peu d'eau tiède suffisent le plus souvent.",
        )
        .await?;
    w.catalog
        .set_category_questions(
            ACTOR,
            &home,
            &[
                CategoryQuestion {
                    question: "Quels sont les délais de livraison ?".into(),
                    answer: "La plupart des articles partent sous deux jours ouvrés.".into(),
                },
                CategoryQuestion {
                    question: "Puis-je retourner un article ?".into(),
                    answer: "Oui, pendant trente jours, sans avoir à dire pourquoi.".into(),
                },
                CategoryQuestion {
                    question: "Les articles sont-ils garantis ?".into(),
                    answer:
                        "Deux ans, comme le veut la loi, et nous réparons quand c'est possible."
                            .into(),
                },
            ],
        )
        .await?;

    // One picture, one price: the product reviews are written of.
    let mug = w
        .product(Spec {
            name: "Tasse en grès",
            slug: "tasse-en-gres",
            description: "Une tasse tournée à la main, émaillée d'un blanc cassé.\n\nChaque \
                          pièce est unique : de légères variations de teinte et de forme font \
                          partie de son charme. Contenance 25 cl.",
            cents: Some(1490),
            pictures: &[(28, 1200, 1200)],
            facts: &[("Matière", "Grès"), ("Couleur", "Blanc")],
            categories: &[&kitchen],
            ..Default::default()
        })
        .await?;

    // Two options, six variants: a price and a picture each, one sold out,
    // one nearly, one reduced.
    let lamp_spec = Spec {
        name: "Lampe de bureau articulée",
        slug: "lampe-de-bureau",
        description: "Un bras articulé, un abat-jour orientable et un pied lesté.\n\nLivrée \
                      avec une ampoule LED E14 à lumière chaude. Câble textile de deux \
                      mètres, interrupteur sur le pied.",
        pictures: &[
            (210, 1600, 2000),
            (45, 1600, 2000),
            (130, 1600, 2000),
            (210, 2000, 1400),
        ],
        facts: &[
            ("Matière", "Acier laqué"),
            ("Puissance", "5 W"),
            ("Classe énergétique", "A"),
            ("Garantie", "2 ans"),
        ],
        categories: &[&decoration],
        delivery: Some((3, 5)),
        brand: Some("Atelier Clair"),
        ..Default::default()
    };
    let (lamp, lamp_pictures) = w.draft(&lamp_spec).await?;
    let colour = w
        .catalog
        .define_option(
            ACTOR,
            &lamp,
            "Couleur",
            vec!["Noir".into(), "Laiton".into(), "Sauge".into()],
        )
        .await?;
    let size = w
        .catalog
        .define_option(ACTOR, &lamp, "Taille", vec!["S".into(), "L".into()])
        .await?;
    let mut lamp_variants = Vec::new();
    for (n, (colour_value, size_value, cents)) in [
        ("Noir", "S", 7500),
        ("Noir", "L", 7900),
        ("Laiton", "S", 6900),
        ("Laiton", "L", 8900),
        ("Sauge", "S", 5900),
        ("Sauge", "L", 7900),
    ]
    .into_iter()
    .enumerate()
    {
        let variant = w
            .catalog
            .define_variant(
                ACTOR,
                &lamp,
                DefineVariant {
                    selections: vec![
                        OptionSelection {
                            option_id: colour.clone(),
                            value: colour_value.into(),
                        },
                        OptionSelection {
                            option_id: size.clone(),
                            value: size_value.into(),
                        },
                    ],
                    sku: Some(format!("LAMPE-{}", n + 1)),
                    amount_cents: cents,
                    currency: CURRENCY.into(),
                    image_id: Some(lamp_pictures[n / 2].clone()),
                },
            )
            .await?;
        lamp_variants.push(variant);
    }
    w.catalog.publish_product(ACTOR, &lamp).await?;
    // On sale at its first price, then reduced: see `Writer::product`.
    w.catalog
        .price_variant(ACTOR, &lamp, &lamp_variants[0], 5900, CURRENCY)
        .await?;
    w.catalog
        .set_compare_at(ACTOR, &lamp, Some(&lamp_variants[0]), Some(7500))
        .await?;
    w.catalog
        .set_stock(ACTOR, &lamp, Some(&lamp_variants[4]), 0)
        .await?;
    w.catalog
        .set_stock(ACTOR, &lamp, Some(&lamp_variants[5]), 2)
        .await?;

    let blanket = w
        .product(Spec {
            name: "Plaid en laine",
            slug: "plaid-en-laine",
            description: "Tissé en pure laine vierge, frangé aux deux bouts.\n\n130 × 180 cm. \
                          Se porte sur les épaules comme sur le canapé.",
            cents: Some(8900),
            was_cents: Some(11900),
            pictures: &[(350, 2000, 1400), (350, 1400, 1400)],
            facts: &[("Matière", "Laine"), ("Couleur", "Rose")],
            categories: &[&decoration],
            stock: Some(2),
            ..Default::default()
        })
        .await?;
    w.product(Spec {
        name: "Vase soufflé",
        slug: "vase-souffle",
        description: "Un verre soufflé à la bouche, teinté dans la masse.",
        cents: Some(4500),
        pictures: &[(170, 1200, 1800)],
        facts: &[("Matière", "Verre"), ("Couleur", "Vert")],
        categories: &[&decoration],
        stock: Some(0),
        ..Default::default()
    })
    .await?;
    let notebook = w
        .product(Spec {
            name: "Carnet ligné",
            slug: "carnet-ligne",
            description: "96 pages lignées, couture apparente.",
            cents: Some(690),
            facts: &[("Couleur", "Bleu")],
            categories: &[&stationery],
            ..Default::default()
        })
        .await?;
    let candles = w
        .product(Spec {
            name: "Coffret découverte de douze bougies parfumées coulées à la main dans un \
                   atelier familial, édition limitée d'automne",
            slug: "coffret-de-bougies",
            description: "Douze senteurs pour traverser la saison, de la figue au feu de \
                          bois.\n\nChaque bougie est coulée à la main dans un verre recyclé, \
                          avec une cire de colza et de soja sans paraffine et une mèche en \
                          coton. Comptez vingt heures de combustion par bougie. Le coffret, \
                          en carton brut, se garde et se réutilise.\n\nLes senteurs : figue, \
                          cèdre, feu de bois, ambre, fleur d'oranger, thé noir, cuir, \
                          mousse, pomme cuite, cannelle, pin, vétiver. Fabriqué en petites \
                          séries : la composition peut varier d'un coffret à l'autre.",
            cents: Some(12900),
            pictures: &[
                (20, 1600, 1600),
                (20, 2000, 1200),
                (40, 1200, 2000),
                (60, 1600, 1600),
                (20, 2400, 1000),
                (300, 1000, 2400),
                (20, 800, 800),
                (0, 1600, 1200),
            ],
            facts: &[
                ("Matière", "Cire végétale"),
                ("Couleur", "Ambre"),
                ("Poids", "2,4 kg"),
                ("Dimensions", "32 × 24 × 9 cm"),
                ("Durée de combustion", "20 h par bougie"),
                ("Mèche", "Coton"),
                ("Fabrication", "France"),
                (
                    "Conseil",
                    "Recoupez la mèche à cinq millimètres avant chaque usage",
                ),
            ],
            categories: &[&decoration, &home],
            delivery: Some((2, 4)),
            brand: Some("Maison Lueur"),
            ..Default::default()
        })
        .await?;
    let pencils = w
        .product(Spec {
            name: "Crayons de couleur",
            slug: "crayons-de-couleur",
            description: "Vingt-quatre crayons en cèdre, mine tendre.",
            cents: Some(1890),
            pictures: &[(260, 1600, 1000)],
            facts: &[("Matière", "Cèdre"), ("Couleur", "Multicolore")],
            categories: &[&stationery],
            ..Default::default()
        })
        .await?;
    let discontinued = w
        .product(Spec {
            name: "Bougeoir en laiton",
            slug: "bougeoir-en-laiton",
            description: "Un modèle qui n'est plus fabriqué.",
            cents: Some(2400),
            pictures: &[(45, 1000, 1400)],
            categories: &[&decoration],
            ..Default::default()
        })
        .await?;

    // Enough of the ordinary to fill a second page of the whole shop, and
    // to give its filters and its price bands something to narrow.
    const THINGS: [(&str, &str); 6] = [
        ("Bougie", "bougie"),
        ("Bol", "bol"),
        ("Coussin", "coussin"),
        ("Assiette", "assiette"),
        ("Torchon", "torchon"),
        ("Photophore", "photophore"),
    ];
    const COLOURS: [(&str, &str, u16); 6] = [
        ("Sable", "sable", 40),
        ("Terracotta", "terracotta", 15),
        ("Sauge", "sauge", 130),
        ("Bleu nuit", "bleu-nuit", 225),
        ("Blanc", "blanc", 60),
        ("Rose", "rose", 345),
    ];
    const SHAPES: [(u32, u32); 4] = [(1200, 1200), (1200, 1500), (1500, 1000), (1000, 1500)];
    let mut ordinary = Vec::new();
    for n in 0..34usize {
        let (thing, thing_slug) = THINGS[n % THINGS.len()];
        let (colour, colour_slug, hue) = COLOURS[(n / THINGS.len() + n) % COLOURS.len()];
        let (width, height) = SHAPES[n % SHAPES.len()];
        let in_kitchen = matches!(thing, "Bol" | "Assiette" | "Torchon");
        let id = w
            .product(Spec {
                name: &format!("{thing} {}", colour.to_lowercase()),
                slug: &format!("{thing_slug}-{colour_slug}-{}", n + 1),
                description: "Un classique de la maison, décliné dans les couleurs de la saison.",
                // From a few euros to well over a hundred.
                cents: Some(490 + (n as u64 * 37 % 29) * 500),
                was_cents: (n % 7 == 3).then_some(490 + (n as u64 * 37 % 29) * 500 + 1500),
                pictures: &[(hue, width, height)],
                facts: &[
                    ("Couleur", colour),
                    ("Matière", if in_kitchen { "Grès" } else { "Coton" }),
                ],
                categories: &[if in_kitchen { &kitchen } else { &decoration }],
                ..Default::default()
            })
            .await?;
        ordinary.push(id);
    }

    w.catalog
        .set_listing_filters(ACTOR, &["Couleur".to_owned(), "Matière".to_owned()])
        .await?;
    w.catalog
        .set_default_delivery_days(ACTOR, Some(DeliveryDays::new(4, 8)?))
        .await?;
    w.catalog
        .pin_category_products(ACTOR, &home, &[candles.clone(), mug.clone()])
        .await?;
    let best: Vec<String> = [&mug, &lamp, &candles, &blanket]
        .into_iter()
        .chain(ordinary.iter().take(6))
        .cloned()
        .collect();
    w.catalog.rank_best_sellers(ACTOR, &best, now()).await?;

    // In English: the parent category and two products, whole; the rest
    // reads in French there.
    w.catalog
        .translate(
            ACTOR,
            TranslationKind::Category,
            &home,
            "en",
            TranslationText {
                name: "Home".into(),
                slug: Some("home".into()),
                description: "Everything for the table, the living room and winter evenings."
                    .into(),
                body: "## Choosing well\n\nAn everyday object is chosen to **last**: a material \
                       you like to touch, a simple shape, a colour you will not tire of."
                    .into(),
                questions: vec![CategoryQuestion {
                    question: "How long does delivery take?".into(),
                    answer: "Most items leave within two working days.".into(),
                }],
                ..Default::default()
            },
        )
        .await?;
    w.catalog
        .translate(
            ACTOR,
            TranslationKind::Product,
            &mug,
            "en",
            TranslationText {
                name: "Stoneware mug".into(),
                slug: Some("stoneware-mug".into()),
                description: "A hand-thrown mug, glazed in off-white.\n\nEach piece is unique: \
                              slight variations in shade and shape are part of its charm. \
                              Holds 25 cl."
                    .into(),
                ..Default::default()
            },
        )
        .await?;
    // For the United Kingdom, only what it says differently: the mug's
    // description, its name left to English.
    w.catalog
        .translate(
            ACTOR,
            TranslationKind::Product,
            &mug,
            "en-gb",
            TranslationText {
                description: "A hand-thrown mug, glazed in off-white.\n\nEach piece is unique: \
                              slight variations in colour and shape are part of its charm. \
                              Holds just under half a pint."
                    .into(),
                ..Default::default()
            },
        )
        .await?;
    w.catalog
        .translate(
            ACTOR,
            TranslationKind::Product,
            &lamp,
            "en",
            TranslationText {
                name: "Articulated desk lamp".into(),
                slug: Some("desk-lamp".into()),
                description: "An articulated arm, an adjustable shade and a weighted base.\n\n\
                              Comes with a warm-light E14 LED bulb. Two-metre fabric cable, \
                              switch on the base."
                    .into(),
                ..Default::default()
            },
        )
        .await?;

    // How the shop sells.
    let shipping_method = w
        .orders
        .add_shipping_method(
            ACTOR,
            NewShippingMethod {
                name: "Livraison standard".into(),
                price_cents: 490,
                currency: CURRENCY.into(),
                countries: Vec::new(),
                free_above_cents: Some(6000),
            },
        )
        .await?;
    w.orders
        .add_shipping_method(
            ACTOR,
            NewShippingMethod {
                name: "Livraison express".into(),
                price_cents: 990,
                currency: CURRENCY.into(),
                countries: vec!["FR".into(), "BE".into()],
                free_above_cents: None,
            },
        )
        .await?;
    w.orders
        .name_shipping_method(ACTOR, "en", &shipping_method, "Standard delivery")
        .await?;
    // A country priced apart, the one English is worded for: the United
    // Kingdom pays in pounds, at prices worked out from the shop's as a
    // back office works them out, and has its own delivery, in pounds
    // too. So the country chooser, a listing in pounds and the checkout
    // priced again can be looked at (#1119).
    w.orders
        .add_shipping_method(
            ACTOR,
            NewShippingMethod {
                name: "Standard delivery".into(),
                price_cents: 450,
                currency: MARKET_CURRENCY.into(),
                countries: vec![MARKET_COUNTRY.into()],
                free_above_cents: Some(5500),
            },
        )
        .await?;
    let market = Market {
        country: MARKET_COUNTRY.into(),
        currency: MARKET_CURRENCY.into(),
        multiplier_bps: SAME_PRICE_BPS,
        ending: PriceEnding::Ninety,
    };
    w.catalog.open_market(ACTOR, market.clone()).await?;
    // Taken out first: nothing borrowed is held while a product is read.
    let written = w.written.borrow().clone();
    for product_id in &written {
        let Some(product) = w.catalog.load_product(product_id).await? else {
            continue;
        };
        let shop = product.shop_amounts();
        if shop.is_empty() {
            continue;
        }
        let Some(amounts) =
            market.work_out(&shop, |cents| Some(cents * MARKET_RATE_MICROS / 1_000_000))
        else {
            continue;
        };
        w.catalog
            .keep_worked_prices(
                ACTOR,
                product_id,
                WorkedPrices {
                    country: market.country.clone(),
                    currency: market.currency.clone(),
                    amounts,
                    basis: PriceBasis {
                        currency: CURRENCY.into(),
                        amounts: shop,
                        multiplier_bps: market.multiplier_bps,
                        ending: market.ending.as_str().to_owned(),
                        rate_micros: MARKET_RATE_MICROS,
                        rate_day: String::new(),
                    },
                },
            )
            .await?;
    }
    w.orders
        .set_return_policy(
            ACTOR,
            Some(ReturnTerms {
                days: 30,
                free: true,
            }),
        )
        .await?;
    w.orders.set_business_buyers(ACTOR, true).await?;
    if let Some(key) = &preview.stripe_key {
        w.orders
            .set_payment_method(
                ACTOR,
                Some(PaymentSetup {
                    provider: timada_orders::PROVIDER_STRIPE.to_owned(),
                    publishable_key: key.clone(),
                }),
            )
            .await?;
    }
    let discount_id = w
        .discounts
        .create_discount(
            ACTOR,
            timada_discounts::CreateDiscount {
                code: DISCOUNT_CODE.into(),
                value: timada_discounts::DiscountValue::Percent(1000),
                ..Default::default()
            },
        )
        .await?
        .id;
    w.discounts
        .create_discount(
            ACTOR,
            timada_discounts::CreateDiscount {
                code: LAPSED_CODE.into(),
                value: timada_discounts::DiscountValue::Percent(2000),
                ..Default::default()
            },
        )
        .await?;
    // With the mug in a cart, the pencils are offered at a price.
    w.discounts
        .create_offer(
            ACTOR,
            timada_discounts::CreateOffer {
                product_id: pencils.clone(),
                variant_id: None,
                price_cents: 1290,
                currency: CURRENCY.into(),
                title: Some("À glisser dans la commande".into()),
                requires_product_id: Some(mug.clone()),
                min_subtotal_cents: None,
                starts_at: None,
                ends_at: None,
            },
        )
        .await?;

    // What the shop says around its pages.
    let announcement = w
        .pages
        .add_announcement(
            ACTOR,
            NewAnnouncement {
                text: "Livraison offerte dès 60 € d'achat".into(),
                starts_at: None,
                ends_at: None,
            },
        )
        .await?;
    w.pages
        .add_announcement(
            ACTOR,
            NewAnnouncement {
                text: format!("-10 % sur votre première commande avec le code **{DISCOUNT_CODE}**"),
                starts_at: None,
                ends_at: None,
            },
        )
        .await?;
    w.pages
        .word_announcement(ACTOR, "en", &announcement, "Free delivery from €60")
        .await?;
    w.pages
        .set_newsletter_popup(
            ACTOR,
            NewsletterPopupSettings {
                shown: true,
                title: "Restons en contact".into(),
                text: "Les nouveautés et les offres réservées aux abonnés, une à deux fois par \
                       mois."
                    .into(),
                delay_secs: 20,
                on_leave: true,
            },
        )
        .await?;

    for page in &preview.pages {
        let id = w
            .pages
            .create_page(
                ACTOR,
                CreatePage {
                    slug: page.slug.clone(),
                    title: page.title.clone(),
                    body: page.body.clone(),
                },
            )
            .await?;
        w.pages.publish_page(ACTOR, &id).await?;
        // What the host words the page as in its other languages: read
        // there in place of the main language's text.
        for (language, title, body) in &page.worded {
            w.pages
                .translate_text(
                    ACTOR,
                    timada_pages::TextKind::Page,
                    &id,
                    language,
                    timada_pages::TextTranslation {
                        title: title.clone(),
                        body: body.clone(),
                        ..Default::default()
                    },
                )
                .await?;
        }
    }

    // The blog: one article with a cover and worded in English, one
    // without either, and enough of them for the list to be a list.
    let article = |slug: &str, title: &str, summary: &str, body: &str| CreateArticle {
        slug: slug.to_owned(),
        title: title.to_owned(),
        summary: summary.to_owned(),
        body: body.to_owned(),
    };
    const ARTICLE_BODY: &str = "Le grès supporte le four, le lave-vaisselle et les années. \
        Encore faut-il le traiter avec quelques égards.\n\n## Au quotidien\n\nUn lavage à \
        l'eau chaude suffit. Évitez les chocs thermiques : pas de plat brûlant sous l'eau \
        froide.\n\n## Les taches tenaces\n\n1. Laissez tremper une heure.\n2. Frottez avec un \
        peu de bicarbonate.\n3. Rincez à l'eau claire.\n\n> Un objet dont on prend soin se \
        transmet.\n\nPour aller plus loin, voyez [notre sélection pour la cuisine](/c/cuisine).";
    let with_cover = w
        .pages
        .create_article(
            ACTOR,
            article(
                "entretenir-le-gres",
                "Comment entretenir le grès",
                "Quelques gestes simples pour garder sa vaisselle des années.",
                ARTICLE_BODY,
            ),
        )
        .await?;
    let (cover_id, cover) = w.picture((28, 2400, 1200));
    w.pages
        .add_article_image(
            ACTOR,
            &with_cover,
            AddArticleImage {
                image_id: cover_id.clone(),
                picture: cover,
            },
        )
        .await?;
    w.pages
        .set_article_cover(ACTOR, &with_cover, Some(&cover_id))
        .await?;
    w.pages.publish_article(ACTOR, &with_cover).await?;
    w.pages
        .translate_text(
            ACTOR,
            TextKind::Article,
            &with_cover,
            "en",
            TextTranslation {
                title: "How to look after stoneware".into(),
                slug: Some("looking-after-stoneware".into()),
                summary: "A few simple habits to keep your tableware for years.".into(),
                body: "Stoneware stands the oven, the dishwasher and the years.\n\n## Day to \
                       day\n\nHot water is enough. Avoid thermal shocks."
                    .into(),
                ..Default::default()
            },
        )
        .await?;
    let without_cover = w
        .pages
        .create_article(
            ACTOR,
            article(
                "nouvelle-collection",
                "La collection d'automne est arrivée",
                "",
                "Des couleurs plus sourdes, des matières plus chaudes : la collection \
                 d'automne est en ligne.\n\nElle a été dessinée avec trois ateliers de la \
                 région, et sera complétée au fil des semaines.",
            ),
        )
        .await?;
    w.pages.publish_article(ACTOR, &without_cover).await?;
    w.pages
        .date_article(ACTOR, &without_cover, now().saturating_sub(12 * DAY))
        .await?;
    for (n, (slug, title)) in [
        ("choisir-une-bougie", "Bien choisir une bougie parfumée"),
        ("la-laine-en-hiver", "La laine, compagne de l'hiver"),
        (
            "dresser-une-table",
            "Dresser une table sans se compliquer la vie",
        ),
        ("dans-l-atelier", "Une journée dans l'atelier"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = w
            .pages
            .create_article(
                ACTOR,
                article(
                    slug,
                    title,
                    "Un article de démonstration, pour voir la liste du blog remplie.",
                    "Un texte court, pour l'exemple.\n\nIl tient en deux paragraphes.",
                ),
            )
            .await?;
        if n % 2 == 0 {
            let (cover_id, cover) = w.picture((90 + 70 * n as u16, 2000, 1200));
            w.pages
                .add_article_image(
                    ACTOR,
                    &id,
                    AddArticleImage {
                        image_id: cover_id.clone(),
                        picture: cover,
                    },
                )
                .await?;
            w.pages
                .set_article_cover(ACTOR, &id, Some(&cover_id))
                .await?;
        }
        w.pages.publish_article(ACTOR, &id).await?;
        w.pages
            .date_article(ACTOR, &id, now().saturating_sub((30 + 20 * n as u64) * DAY))
            .await?;
    }

    super::sales::write_reviews(w.executor, &mug, "Tasse en grès").await?;

    let sold = |product_id: &str, name: &'static str, cents: u64| Sold {
        product_id: product_id.to_owned(),
        variant_id: None,
        name,
        label: None,
        cents,
    };
    Ok(Shop {
        // Everything written above but the one product a cart outlives.
        published: 7 + ordinary.len(),
        products: SampleProducts {
            simple: "tasse-en-gres".into(),
            with_options: "lampe-de-bureau".into(),
            few_left: "plaid-en-laine".into(),
            sold_out: "vase-souffle".into(),
            retired: "bougeoir-en-laiton".into(),
            without_picture: "carnet-ligne".into(),
            long: "coffret-de-bougies".into(),
            unreviewed: "crayons-de-couleur".into(),
        },
        categories: SampleCategories {
            parent: "maison".into(),
            leaf: "decoration".into(),
            empty: "jardin".into(),
        },
        articles: SampleArticles {
            with_cover: "entretenir-le-gres".into(),
            without_cover: "nouvelle-collection".into(),
        },
        in_english: SampleInEnglish {
            product: "stoneware-mug".into(),
            other_product: "desk-lamp".into(),
            category: "home".into(),
            article: "looking-after-stoneware".into(),
        },
        mug: sold(&mug, "Tasse en grès", 1490),
        lamp: Sold {
            product_id: lamp,
            variant_id: Some(lamp_variants[3].clone()),
            name: "Lampe de bureau articulée",
            label: Some("Laiton / L"),
            cents: 8900,
        },
        blanket: sold(&blanket, "Plaid en laine", 8900),
        notebook: sold(&notebook, "Carnet ligné", 690),
        candles: sold(&candles, "Coffret de douze bougies parfumées", 12900),
        discontinued: sold(&discontinued, "Bougeoir en laiton", 2400),
        shipping_method,
        discount_id,
    })
}
