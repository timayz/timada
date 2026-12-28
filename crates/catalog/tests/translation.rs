mod common;

use common::*;
use evento::ProjectionAggregate;
use timada_catalog::{
    CatalogError, CategoryQuestion, CreateCategory, CreateProduct, MachineWritten, TranslationKind,
    TranslationText,
};

const PRODUCT: TranslationKind = TranslationKind::Product;
const CATEGORY: TranslationKind = TranslationKind::Category;

fn named(name: &str) -> TranslationText {
    TranslationText {
        name: name.to_owned(),
        ..Default::default()
    }
}

fn at(name: &str, slug: &str) -> TranslationText {
    TranslationText {
        slug: Some(slug.to_owned()),
        ..named(name)
    }
}

#[tokio::test]
async fn a_product_is_worded_in_another_language_beside_its_own() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    assert_eq!(
        cmd.load_translation(PRODUCT, &tree.id, "en").await.unwrap(),
        None
    );

    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        " EN ",
        TranslationText {
            description: " Three floors of sisal. ".to_owned(),
            meta_title: "Cat tree, 3 floors".to_owned(),
            // A product has no buying guide and answers no questions.
            body: "ignored".to_owned(),
            questions: vec![CategoryQuestion {
                question: "ignored".to_owned(),
                answer: "ignored".to_owned(),
            }],
            ..named("  Cat Tree ")
        },
    )
    .await
    .unwrap();
    let english = cmd
        .load_translation(PRODUCT, &tree.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(english.kind, "product");
    assert_eq!(english.subject_id, tree.id);
    assert_eq!(english.language, "en");
    assert_eq!(english.name, "Cat Tree");
    assert_eq!(english.slug, "cat-tree");
    assert_eq!(english.description, "Three floors of sisal.");
    assert_eq!(english.meta_title, "Cat tree, 3 floors");
    assert_eq!(english.body, "");
    assert!(english.questions.is_empty());
    // Name, description and search engines' words, in one write.
    assert_eq!(english.aggregate_version().unwrap(), 3);

    // The product's own stream is untouched, and so is its version.
    let after = cmd.load_product(&tree.id).await.unwrap().unwrap();
    assert_eq!(after.name, "Arbre à chat");
    assert_eq!(after.slug, "arbre-a-chat");
    assert_eq!(
        after.aggregate_version().unwrap(),
        tree.aggregate_version().unwrap()
    );

    // The same words write nothing; a new description writes that alone.
    let again = TranslationText {
        description: "Three floors of sisal.".to_owned(),
        meta_title: "Cat tree, 3 floors".to_owned(),
        ..named("Cat Tree")
    };
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", again.clone())
        .await
        .unwrap();
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            description: "Four floors.".to_owned(),
            ..again
        },
    )
    .await
    .unwrap();
    let english = cmd
        .load_translation(PRODUCT, &tree.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(english.description, "Four floors.");
    assert_eq!(english.aggregate_version().unwrap(), 4);

    // Each language has its own stream.
    cmd.translate(ALICE, PRODUCT, &tree.id, "de", named("Kratzbaum"))
        .await
        .unwrap();
    let both = cmd
        .load_translations(
            PRODUCT,
            &tree.id,
            &["en".to_owned(), "es".to_owned(), "de".to_owned()],
        )
        .await
        .unwrap();
    let names: Vec<&str> = both.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Cat Tree", "Kratzbaum"]);
}

#[tokio::test]
async fn a_slug_is_held_once_in_a_language_and_kept_across_renames() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    let post = create_product(&cmd, "Griffoir").await;
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await
        .unwrap();

    // Another product naming itself the same gets a suffix; asking for the
    // slug itself is refused.
    cmd.translate(ALICE, PRODUCT, &post.id, "en", named("Cat tree"))
        .await
        .unwrap();
    let scratching = cmd
        .load_translation(PRODUCT, &post.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert!(
        scratching.slug.starts_with("cat-tree-"),
        "{}",
        scratching.slug
    );
    let taken = cmd
        .translate(ALICE, PRODUCT, &post.id, "en", at("Cat tree", "cat-tree"))
        .await;
    assert!(matches!(taken, Err(CatalogError::SlugTaken)), "{taken:?}");
    // The same slug in another language is another slug; a category does
    // not take it where a product goes by it.
    cmd.translate(ALICE, PRODUCT, &post.id, "de", at("Kratzbaum", "cat-tree"))
        .await
        .unwrap();
    let cats = create_category(&cmd, "Chats").await;
    let taken = cmd
        .translate(ALICE, CATEGORY, &cats.id, "en", at("Cats", "cat-tree"))
        .await;
    assert!(matches!(taken, Err(CatalogError::SlugTaken)), "{taken:?}");

    // A new name keeps the address; a new slug moves it and remembers the
    // old one, which is free at once.
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Big Cat Tree"))
        .await
        .unwrap();
    let english = cmd
        .load_translation(PRODUCT, &tree.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (english.name.as_str(), english.slug.as_str()),
        ("Big Cat Tree", "cat-tree")
    );
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        at("Big Cat Tree", "Big-Cat-Tree"),
    )
    .await
    .unwrap();
    let english = cmd
        .load_translation(PRODUCT, &tree.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(english.slug, "big-cat-tree");
    let former: Vec<&str> = english
        .former_slugs
        .iter()
        .map(|was| was.slug.as_str())
        .collect();
    assert_eq!(former, ["cat-tree"]);
    cmd.translate(ALICE, PRODUCT, &post.id, "en", at("Cat tree", "cat-tree"))
        .await
        .unwrap();

    // A slug that is another product's own in the main language stays its
    // address in every language it is not translated into.
    let taken = cmd
        .translate(ALICE, PRODUCT, &tree.id, "es", at("Árbol", "griffoir"))
        .await;
    assert!(matches!(taken, Err(CatalogError::SlugTaken)), "{taken:?}");
    // Its own main slug is its own to keep (a brand reads the same anywhere).
    cmd.translate(ALICE, PRODUCT, &tree.id, "es", at("Árbol", "arbre-a-chat"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_dropped_translation_frees_its_slug_and_starts_again_empty() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    let post = create_product(&cmd, "Griffoir").await;
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            description: "Three floors.".to_owned(),
            ..named("Cat Tree")
        },
    )
    .await
    .unwrap();
    cmd.drop_translation(ALICE, PRODUCT, &tree.id, "en")
        .await
        .unwrap();
    // Told twice, nothing more happens.
    cmd.drop_translation(ALICE, PRODUCT, &tree.id, "en")
        .await
        .unwrap();
    assert_eq!(
        cmd.load_translation(PRODUCT, &tree.id, "en").await.unwrap(),
        None
    );
    let gone = cmd
        .load_translation_any(PRODUCT, &tree.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert!(gone.dropped);
    assert_eq!(gone.aggregate_version().unwrap(), 3);
    assert_eq!(gone.former_slugs.len(), 1);

    // The slug is another product's to take, and the first comes back
    // under another, with nothing of what it said before.
    cmd.translate(
        ALICE,
        PRODUCT,
        &post.id,
        "en",
        at("Scratching post", "cat-tree"),
    )
    .await
    .unwrap();
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await
        .unwrap();
    let back = cmd
        .load_translation(PRODUCT, &tree.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert!(back.slug.starts_with("cat-tree-"), "{}", back.slug);
    assert_eq!(back.description, "");

    // An archived product's slug is free too.
    cmd.archive_product(ALICE, &post.id).await.unwrap();
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", at("Cat Tree", "cat-tree"))
        .await
        .unwrap();
}

/// Whether a machine wrote a product's name and its description in a
/// language is said with the texts, on a stream of its own (the
/// translation's is one a storefront built before reads whole), kept by a
/// write that says nothing of it, and gone with the translation.
#[tokio::test]
async fn a_translation_says_which_of_its_texts_a_machine_wrote() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    let by = |name: bool, description: bool| Some(MachineWritten { name, description });
    let english = async || {
        cmd.load_translation(PRODUCT, &tree.id, "en")
            .await
            .unwrap()
            .unwrap()
    };

    // A person's translation says nothing, and writes no event for it.
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await
        .unwrap();
    let said = english().await;
    assert!(!said.ai_name && !said.ai_description);
    assert_eq!(said.aggregate_version().unwrap(), 1);

    // A machine words both: the name and the description on the
    // translation's stream, who wrote them beside it.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            description: "Three floors of sisal.".to_owned(),
            by_machine: by(true, true),
            ..named("Cat tree, 3 floors")
        },
    )
    .await
    .unwrap();
    let said = english().await;
    assert!(said.ai_name && said.ai_description);
    assert_eq!(said.aggregate_version().unwrap(), 3);

    // A write that says nothing of it keeps the marks; the same again
    // writes nothing.
    let kept = TranslationText {
        description: "Three floors of sisal.".to_owned(),
        meta_title: "Cat tree".to_owned(),
        ..named("Cat tree, 3 floors")
    };
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", kept.clone())
        .await
        .unwrap();
    let said = english().await;
    assert!(said.ai_name && said.ai_description);
    let version = said.aggregate_version().unwrap();
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            by_machine: by(true, true),
            ..kept.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(english().await.aggregate_version().unwrap(), version);

    // A person rewrote the name and takes its mark off.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            name: "Cat Tree".to_owned(),
            by_machine: by(false, true),
            ..kept.clone()
        },
    )
    .await
    .unwrap();
    let said = english().await;
    assert!(!said.ai_name && said.ai_description);
    // The marks alone, ticked by hand, leave the translation's stream as
    // it is.
    let version = said.aggregate_version().unwrap();
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            name: "Cat Tree".to_owned(),
            by_machine: by(true, true),
            ..kept.clone()
        },
    )
    .await
    .unwrap();
    let said = english().await;
    assert!(said.ai_name && said.ai_description);
    assert_eq!(said.aggregate_version().unwrap(), version);

    // A description left to the main language is not the translation's to
    // answer for, whatever the write says.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            by_machine: by(false, true),
            ..named("Cat Tree")
        },
    )
    .await
    .unwrap();
    let said = english().await;
    assert_eq!(said.description, "");
    assert!(!said.ai_description);

    // Dropped, then worded again by a person: nothing is left of the marks.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        TranslationText {
            by_machine: by(true, false),
            ..named("Cat Tree")
        },
    )
    .await
    .unwrap();
    assert!(english().await.ai_name);
    cmd.drop_translation(ALICE, PRODUCT, &tree.id, "en")
        .await
        .unwrap();
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await
        .unwrap();
    let said = english().await;
    assert!(!said.ai_name && !said.ai_description);

    // A category has no feed to say it in: its translation carries none.
    let cats = create_category(&cmd, "Chats").await;
    cmd.translate(
        ALICE,
        CATEGORY,
        &cats.id,
        "en",
        TranslationText {
            description: "All for cats.".to_owned(),
            by_machine: by(true, true),
            ..named("Cats")
        },
    )
    .await
    .unwrap();
    let said = cmd
        .load_translation(CATEGORY, &cats.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert!(!said.ai_name && !said.ai_description);
}

#[tokio::test]
async fn a_category_is_worded_with_its_guide_and_its_questions() {
    let cmd = command().await;
    let cats = create_category(&cmd, "Chats").await;
    let asked = vec![CategoryQuestion {
        question: "  Which size? ".to_owned(),
        answer: "Measure your cat.\r\nThen add 20 cm.".to_owned(),
    }];
    cmd.translate(
        ALICE,
        CATEGORY,
        &cats.id,
        "en",
        TranslationText {
            description: "Everything for cats.".to_owned(),
            body: "## How to choose\n\nBy size.".to_owned(),
            questions: asked,
            ..named("Cats")
        },
    )
    .await
    .unwrap();
    let english = cmd
        .load_translation(CATEGORY, &cats.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(english.kind, "category");
    assert_eq!(english.slug, "cats");
    assert_eq!(english.body, "## How to choose\n\nBy size.");
    assert_eq!(english.questions[0].question, "Which size?");
    assert_eq!(
        english.questions[0].answer,
        "Measure your cat.\nThen add 20 cm."
    );
    // A product and a category translate apart, even under one id.
    assert_eq!(
        cmd.load_translation(PRODUCT, &cats.id, "en").await.unwrap(),
        None
    );
}

#[tokio::test]
async fn what_cannot_be_worded_is_refused() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    let cats = create_category(&cmd, "Chats").await;

    let off_list = cmd
        .translate(ALICE, PRODUCT, &tree.id, "zz", named("X"))
        .await;
    assert!(
        matches!(off_list, Err(CatalogError::InvalidLanguage)),
        "{off_list:?}"
    );
    let nameless = cmd
        .translate(ALICE, PRODUCT, &tree.id, "en", named(" "))
        .await;
    assert!(
        matches!(nameless, Err(CatalogError::InvalidName)),
        "{nameless:?}"
    );
    let bad_slug = cmd
        .translate(ALICE, PRODUCT, &tree.id, "en", at("Cat Tree", "Cat Tree!"))
        .await;
    assert!(
        matches!(bad_slug, Err(CatalogError::InvalidSlug)),
        "{bad_slug:?}"
    );
    let long = cmd
        .translate(
            ALICE,
            CATEGORY,
            &cats.id,
            "en",
            TranslationText {
                meta_title: "x".repeat(500),
                ..named("Cats")
            },
        )
        .await;
    assert!(matches!(long, Err(CatalogError::InvalidSeo)), "{long:?}");
    let missing = cmd
        .translate(ALICE, PRODUCT, "nope", "en", named("X"))
        .await;
    assert!(
        matches!(missing, Err(CatalogError::NotFound)),
        "{missing:?}"
    );
    let no_category = cmd
        .translate(ALICE, CATEGORY, &tree.id, "en", named("X"))
        .await;
    assert!(
        matches!(no_category, Err(CatalogError::CategoryNotFound)),
        "{no_category:?}"
    );

    cmd.archive_product(ALICE, &tree.id).await.unwrap();
    let archived = cmd
        .translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await;
    assert!(
        matches!(archived, Err(CatalogError::Archived)),
        "{archived:?}"
    );
    // Nothing was written along the way.
    assert_eq!(
        cmd.load_translation_any(PRODUCT, &tree.id, "en")
            .await
            .unwrap(),
        None
    );
}

/// Under `/en` a translation's slug is its thing's address: a main slug
/// landing on it would leave the other thing without one there (#649).
#[tokio::test]
async fn a_main_slug_never_lands_on_another_things_translation() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await
        .unwrap();

    // Asked for, the slug is refused; given by a name, it gets a suffix,
    // at a creation and at a rename alike.
    let taken = cmd
        .create_product(
            ALICE,
            CreateProduct {
                slug: Some("cat-tree".to_owned()),
                ..create("Cat Tree")
            },
        )
        .await;
    assert!(matches!(taken, Err(CatalogError::SlugTaken)), "{taken:?}");
    let namesake = create_product(&cmd, "Cat Tree").await;
    assert!(namesake.slug.starts_with("cat-tree-"), "{}", namesake.slug);
    let post = create_product(&cmd, "Griffoir").await;
    cmd.rename_product(ALICE, &post.id, "Cat tree")
        .await
        .unwrap();
    let post = cmd.load_product(&post.id).await.unwrap().unwrap();
    assert!(post.slug.starts_with("cat-tree-"), "{}", post.slug);

    // A category's translation guards the categories' slugs.
    let cats = create_category(&cmd, "Chats").await;
    cmd.translate(ALICE, CATEGORY, &cats.id, "de", at("Katzen", "katzen"))
        .await
        .unwrap();
    let taken = cmd
        .create_category(
            ALICE,
            CreateCategory {
                slug: Some("katzen".to_owned()),
                ..new_category("Katzen")
            },
        )
        .await;
    assert!(matches!(taken, Err(CatalogError::SlugTaken)), "{taken:?}");
    let namesake = create_category(&cmd, "Katzen").await;
    assert!(namesake.slug.starts_with("katzen-"), "{}", namesake.slug);

    // A translation that moved to another slug, was dropped, or whose
    // product is archived no longer holds anything.
    let bowl = create_product(&cmd, "Gamelle").await;
    cmd.translate(ALICE, PRODUCT, &bowl.id, "en", named("Bowl"))
        .await
        .unwrap();
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en",
        at("Cat Tree", "big-cat-tree"),
    )
    .await
    .unwrap();
    cmd.rename_product(ALICE, &bowl.id, "Cat Tree")
        .await
        .unwrap();
    let renamed = cmd.load_product(&bowl.id).await.unwrap().unwrap();
    assert_eq!(renamed.slug, "cat-tree");

    cmd.drop_translation(ALICE, PRODUCT, &tree.id, "en")
        .await
        .unwrap();
    cmd.create_product(
        ALICE,
        CreateProduct {
            slug: Some("big-cat-tree".to_owned()),
            ..create("Big Cat Tree")
        },
    )
    .await
    .unwrap();

    cmd.archive_product(ALICE, &bowl.id).await.unwrap();
    cmd.create_product(
        ALICE,
        CreateProduct {
            slug: Some("bowl".to_owned()),
            ..create("Bowl")
        },
    )
    .await
    .unwrap();
}

/// The thing itself may take, as its main slug, the one its own
/// translation goes by.
#[tokio::test]
async fn a_thing_may_go_by_its_own_translations_slug() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    cmd.translate(ALICE, PRODUCT, &tree.id, "en", named("Cat Tree"))
        .await
        .unwrap();
    cmd.rename_product(ALICE, &tree.id, "Cat Tree")
        .await
        .unwrap();
    let tree = cmd.load_product(&tree.id).await.unwrap().unwrap();
    assert_eq!(tree.slug, "cat-tree");
}

/// A product's address ends with its slug under a category's path, where
/// a sub-category's slug would be: one slug names one thing, whatever its
/// kind (#663).
#[tokio::test]
async fn a_product_and_a_category_never_share_a_slug() {
    let cmd = command().await;
    let taken = |refused: Result<_, CatalogError>| {
        assert!(matches!(refused, Err(CatalogError::SlugTaken)), "taken");
    };

    // Main slug against main slug, either way round; a name gets a suffix.
    let bowls = create_category(&cmd, "Gamelles").await;
    assert_eq!(bowls.slug, "gamelles");
    let asked = CreateProduct {
        slug: Some("gamelles".to_owned()),
        ..create("Gamelles")
    };
    taken(cmd.create_product(ALICE, asked).await.map(|_| ()));
    let namesake = create_product(&cmd, "Gamelles").await;
    assert!(namesake.slug.starts_with("gamelles-"), "{}", namesake.slug);
    let mouse = create_product(&cmd, "Souris").await;
    let asked = CreateCategory {
        slug: Some("souris".to_owned()),
        ..new_category("Souris")
    };
    taken(cmd.create_category(ALICE, asked).await.map(|_| ()));
    let namesake = create_category(&cmd, "Souris").await;
    assert!(namesake.slug.starts_with("souris-"), "{}", namesake.slug);

    // A translation's slug against the other kind's: a main slug (which
    // the thing also goes by in a language it is not worded in), and a
    // slug of the same language.
    taken(
        cmd.translate(ALICE, CATEGORY, &bowls.id, "en", at("Mouse", "souris"))
            .await,
    );
    taken(
        cmd.translate(ALICE, PRODUCT, &mouse.id, "en", at("Bowls", "gamelles"))
            .await,
    );
    cmd.translate(ALICE, CATEGORY, &bowls.id, "en", at("Bowls", "bowls"))
        .await
        .unwrap();
    taken(
        cmd.translate(ALICE, PRODUCT, &mouse.id, "en", at("Bowls", "bowls"))
            .await,
    );
    // Another language is another address: the category goes by its main
    // slug in German, not by its English one.
    cmd.translate(ALICE, PRODUCT, &mouse.id, "de", at("Maus", "bowls"))
        .await
        .unwrap();

    // And a main slug against the other kind's translations, in any
    // language.
    let asked = CreateProduct {
        slug: Some("bowls".to_owned()),
        ..create("Bowls")
    };
    taken(cmd.create_product(ALICE, asked).await.map(|_| ()));
    cmd.translate(ALICE, PRODUCT, &mouse.id, "en", at("Mouse", "mouse"))
        .await
        .unwrap();
    let asked = CreateCategory {
        slug: Some("mouse".to_owned()),
        ..new_category("Mouse")
    };
    taken(cmd.create_category(ALICE, asked).await.map(|_| ()));
}

/// A category's page is at its slug, so it takes none of the names the
/// storefront keeps for its own pages, nor a language's code.
#[tokio::test]
async fn a_category_takes_no_address_of_the_storefronts_own() {
    let cmd = command().await;
    for name in ["blog", "shop", "en", "mentions-legales"] {
        let asked = CreateCategory {
            slug: Some(name.to_owned()),
            ..new_category("Divers")
        };
        let refused = cmd.create_category(ALICE, asked).await;
        assert!(
            matches!(refused, Err(CatalogError::SlugReserved)),
            "{name}: {refused:?}"
        );
    }
    // A name that gives one gets a suffix; a product may go by any.
    let blog = create_category(&cmd, "Blog").await;
    assert!(blog.slug.starts_with("blog-"), "{}", blog.slug);
    let refused = cmd
        .translate(ALICE, CATEGORY, &blog.id, "en", at("Cart", "cart"))
        .await;
    assert!(
        matches!(refused, Err(CatalogError::SlugReserved)),
        "{refused:?}"
    );
    cmd.translate(ALICE, CATEGORY, &blog.id, "en", named("Cart"))
        .await
        .unwrap();
    let english = cmd
        .load_translation(CATEGORY, &blog.id, "en")
        .await
        .unwrap()
        .unwrap();
    assert!(english.slug.starts_with("cart-"), "{}", english.slug);
    let cart = create_product(&cmd, "Cart").await;
    assert_eq!(cart.slug, "cart");
}

#[tokio::test]
async fn a_countrys_wording_says_only_what_differs() {
    let cmd = command().await;
    let tree = create_product(&cmd, "Arbre à chat").await;
    // Nothing said: nothing written.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en-gb",
        TranslationText::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        cmd.load_translation(PRODUCT, &tree.id, "en-gb")
            .await
            .unwrap(),
        None
    );
    // A description alone: no name, and no address of its own, whatever
    // slug is asked for.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        " EN-GB ",
        TranslationText {
            description: "Three storeys of sisal.".to_owned(),
            slug: Some("cat-tree-uk".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let british = cmd
        .load_translation(PRODUCT, &tree.id, "en-gb")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(british.kind, "product");
    assert_eq!(british.subject_id, tree.id);
    assert_eq!(british.language, "en-gb");
    assert_eq!((british.name.as_str(), british.slug.as_str()), ("", ""));
    assert_eq!(british.description, "Three storeys of sisal.");
    // A name of its own keeps the language's address.
    cmd.translate(
        ALICE,
        PRODUCT,
        &tree.id,
        "en-gb",
        TranslationText {
            description: "Three storeys of sisal.".to_owned(),
            ..named("Cat Tower")
        },
    )
    .await
    .unwrap();
    let british = cmd
        .load_translation(PRODUCT, &tree.id, "en-gb")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (british.name.as_str(), british.slug.as_str()),
        ("Cat Tower", "")
    );
    // A language alone still needs its name; a country off the list is no
    // wording.
    let unnamed = cmd
        .translate(ALICE, PRODUCT, &tree.id, "en", TranslationText::default())
        .await;
    assert!(
        matches!(unnamed, Err(CatalogError::InvalidName)),
        "{unnamed:?}"
    );
    let unknown = cmd
        .translate(ALICE, PRODUCT, &tree.id, "en-zz", named("x"))
        .await;
    assert!(
        matches!(unknown, Err(CatalogError::InvalidLanguage)),
        "{unknown:?}"
    );
    // No category goes by what a country's addresses start with.
    assert!(timada_catalog::is_reserved_slug("en-gb"));
    assert!(!timada_catalog::is_reserved_slug("en-zz"));
}
