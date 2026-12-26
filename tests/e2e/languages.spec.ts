import { expect, test } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { createTenant, uniqueTenant } from "./tenants";

// Languages: an owner says under /t/{slug}/languages which language the
// shop is written in and which ones it is translated into.

test("an owner names the languages the storefront is read in", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Polyglot Shop");
  await createTenant(page, name);

  await page.getByRole("link", { name: "Languages", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/t/${slug}/languages$`));
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Languages");
  const form = page.locator("form[data-shop-languages]");
  await expect(form).toHaveAttribute("data-shop-languages", "none");

  await form.getByLabel("Main language").selectOption("fr");
  await form.getByRole("checkbox", { name: "English" }).check();
  await form.getByRole("checkbox", { name: "German" }).check();
  // The main one among the others counts once.
  await form.getByRole("checkbox", { name: "French" }).check();
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(form).toHaveAttribute("data-shop-languages", "set");
  await expect(form.getByLabel("Main language")).toHaveValue("fr");
  await expect(form.getByRole("checkbox", { name: "English" })).toBeChecked();
  await expect(form.getByRole("checkbox", { name: "German" })).toBeChecked();
  await expect(form.getByRole("checkbox", { name: "French" })).not.toBeChecked();

  // A language taken off, and another main one.
  await form.getByRole("checkbox", { name: "German" }).uncheck();
  await form.getByLabel("Main language").selectOption("en");
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(form.getByLabel("Main language")).toHaveValue("en");
  await expect(form.getByRole("checkbox", { name: "English" })).not.toBeChecked();
  await expect(form.getByRole("checkbox", { name: "German" })).not.toBeChecked();
});

test("an owner words a product and a category in another language", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Worded Shop");
  await createTenant(page, name);

  // A shop read in one language has nothing to translate into.
  await page.goto(`/t/${slug}/products`);
  await page.getByLabel("Name").fill("Arbre à chat");
  await page.getByRole("button", { name: "Create product" }).click();
  await expect(page.getByRole("status")).toContainText("Product created");
  const productUrl = page.url().split("?")[0];
  const tabs = page.getByRole("navigation", { name: "Product sections" });
  await expect(tabs.getByRole("link", { name: "Translations" })).toHaveCount(0);

  await page.goto(`/t/${slug}/languages`);
  const languages = page.locator("form[data-shop-languages]");
  await languages.getByLabel("Main language").selectOption("fr");
  await languages.getByRole("checkbox", { name: "English" }).check();
  await languages.getByRole("checkbox", { name: "German" }).check();
  await languages.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");

  // The product: a card a language, the main wording where one is empty.
  await page.goto(productUrl);
  await tabs.getByRole("link", { name: "Translations" }).click();
  const english = page.locator("[data-translation=en]");
  const german = page.locator("[data-translation=de]");
  await expect(english).toHaveAttribute("data-translation-state", "none");
  await expect(english.getByLabel("Translated name")).toHaveAttribute("placeholder", "Arbre à chat");
  await english.getByLabel("Translated name").fill("Cat Tree");
  await english.getByLabel("Translated description", { exact: true }).fill("Three floors of sisal.");
  await english.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await expect(english).toHaveAttribute("data-translation-state", "set");
  await expect(german).toHaveAttribute("data-translation-state", "none");
  // Its address there was made from the name.
  await expect(english.getByLabel("Address in this language")).toHaveValue("cat-tree");
  await expect(english.getByLabel("Translated description", { exact: true })).toHaveValue("Three floors of sisal.");
  // The product itself did not move.
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Arbre à chat");

  // An address that is no slug is refused, and one given moves it.
  await english.getByLabel("Address in this language").fill("Cat Tree!");
  await english.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("alert").first()).toBeVisible();
  await expect(english.getByLabel("Address in this language")).toHaveValue("cat-tree");
  await english.getByLabel("Address in this language").fill("big-cat-tree");
  await english.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await expect(english.getByLabel("Address in this language")).toHaveValue("big-cat-tree");

  // Removed, visitors read the main wording again.
  await english.getByRole("button", { name: "Remove translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation removed");
  await expect(english).toHaveAttribute("data-translation-state", "none");
  await expect(english.getByLabel("Translated name")).toHaveValue("");

  // A category has its buying guide and its questions to word too.
  await page.goto(`/t/${slug}/categories`);
  await page.getByLabel("Name").fill("Chats");
  await page.getByRole("button", { name: "Create category" }).click();
  await expect(page.getByRole("status")).toContainText("Category created.");
  await page.locator("[data-category-translations]").click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Translations of Chats");
  const cats = page.locator("[data-translation=de]");
  await cats.getByLabel("Translated name").fill("Katzen");
  await cats.getByLabel("Translated buying guide").fill("## Wie wählen\n\nNach Größe.");
  await cats.getByLabel("Translated questions").fill("Welche Größe?\nMessen Sie Ihre Katze.");
  await cats.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await expect(cats).toHaveAttribute("data-translation-state", "set");
  await expect(cats.getByLabel("Address in this language")).toHaveValue("katzen");
  await expect(cats.getByLabel("Translated questions")).toHaveValue("Welche Größe?\nMessen Sie Ihre Katze.");
  await expect(page.locator("[data-translation=en]")).toHaveAttribute("data-translation-state", "none");
});

test("an owner words a page and an article in another language", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Texts Shop");
  await createTenant(page, name);
  await page.goto(`/t/${slug}/languages`);
  const languages = page.locator("form[data-shop-languages]");
  await languages.getByLabel("Main language").selectOption("fr");
  await languages.getByRole("checkbox", { name: "English" }).check();
  await languages.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");

  // A page: a title and a text, no address of its own.
  await page.goto(`/t/${slug}/pages`);
  await page.getByRole("link", { name: "New page" }).click();
  await page.locator("#page-title").fill("Mentions légales");
  await page.locator("#page-body").fill("Le site est édité par Acme.");
  await page.getByRole("button", { name: "Save draft" }).click();
  await expect(page.getByRole("status")).toContainText("Draft saved.");
  await page.locator("[data-translations-link]").click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Translations of Mentions légales");
  const english = page.locator("[data-translation=en]");
  await expect(english).toHaveAttribute("data-translation-state", "none");
  await expect(english.getByLabel("Address in this language")).toHaveCount(0);
  await expect(english.getByLabel("Translated title", { exact: true })).toHaveAttribute("placeholder", "Mentions légales");
  await english.getByLabel("Translated title", { exact: true }).fill("Legal notice");
  await english.getByLabel("Translated content (Markdown)").fill("The site is published by Acme.");
  await english.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await expect(english).toHaveAttribute("data-translation-state", "set");
  await expect(english.getByLabel("Translated content (Markdown)")).toHaveValue("The site is published by Acme.");
  await english.getByRole("button", { name: "Remove translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation removed");
  await expect(english).toHaveAttribute("data-translation-state", "none");

  // An article has its address and its summary there too.
  await page.goto(`/t/${slug}/articles`);
  await page.getByRole("link", { name: "New article" }).click();
  await page.locator("#article-title").fill("Choisir sa taille");
  await page.locator("#article-body").fill("Du S au XL.");
  await page.getByRole("button", { name: "Save draft" }).click();
  await expect(page.getByRole("status")).toContainText("Draft saved.");
  await page.locator("[data-translations-link]").click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Translations of Choisir sa taille");
  await english.getByLabel("Translated title", { exact: true }).fill("Choosing a size");
  await english.getByLabel("Translated summary").fill("In two minutes.");
  await english.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await expect(english.getByLabel("Address in this language")).toHaveValue("choosing-a-size");
  await expect(english.getByLabel("Translated summary")).toHaveValue("In two minutes.");
  await page.getByRole("link", { name: "Back to the article" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Choisir sa taille");
});

test("the languages page lists the pages still to write in each language", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Notice Shop");
  await createTenant(page, name);

  // A published page and a draft, written before any other language.
  await page.goto(`/t/${slug}/pages`);
  await page.getByRole("link", { name: "New page" }).click();
  await page.locator("#page-title").fill("Mentions légales");
  await page.locator("#page-body").fill("Le site est édité par Acme.");
  await page.getByRole("button", { name: "Save draft" }).click();
  await expect(page.getByRole("status")).toContainText("Draft saved.");
  await page.getByRole("button", { name: "Publish" }).click();
  await expect(page.getByRole("status")).toContainText("Published");
  await page.goto(`/t/${slug}/pages`);
  await page.getByRole("link", { name: "New page" }).click();
  await page.locator("#page-title").fill("Brouillon");
  await page.getByRole("button", { name: "Save draft" }).click();
  await expect(page.getByRole("status")).toContainText("Draft saved.");

  // One language: nothing to write.
  await page.goto(`/t/${slug}/languages`);
  const form = page.locator("form[data-shop-languages]");
  await form.getByLabel("Main language").selectOption("fr");
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(page.getByRole("status")).not.toContainText("still to write");
  await expect(page.locator("[data-pages-to-write]")).toHaveCount(0);

  // German is shown at once, and the page it does not say is named. The
  // list of pages is a moment behind: ask until it holds the page.
  await form.getByRole("checkbox", { name: "German" }).check();
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  const german = page.locator("[data-language-pages=de]");
  await expect(async () => {
    await page.goto(`/t/${slug}/languages`);
    await expect(german).toHaveAttribute("data-pages-left", "1");
  }).toPass();
  await expect(german).toContainText("1 of 1 still to write");
  const left = german.locator("[data-page-to-write]");
  await expect(left).toHaveAttribute("data-page-to-write", "missing");
  await expect(left).toContainText("No translation");
  await expect(german).not.toContainText("Brouillon");

  // Saving again says which language has pages left.
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Pages are still to write in German");

  // The link leads to the page's German card; once written, nothing is left.
  await left.getByRole("link", { name: "Mentions légales" }).click();
  await expect(page).toHaveURL(/\/translations#translation-de$/);
  const card = page.locator("[data-translation=de]");
  await card.getByLabel("Translated title", { exact: true }).fill("Impressum");
  await card.getByLabel("Translated content (Markdown)").fill("Acme GmbH, Musterstraße 1, Berlin.");
  await card.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await page.goto(`/t/${slug}/languages`);
  await expect(german).toHaveAttribute("data-pages-left", "0");
  await expect(german).toContainText("Its one page is written.");
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).not.toContainText("still to write");
});

test("an owner words the storefront for a country", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Country Shop");
  await createTenant(page, name);

  await page.goto(`/t/${slug}/products`);
  await page.getByLabel("Name").fill("Arbre à chat");
  await page.getByRole("button", { name: "Create product" }).click();
  await expect(page.getByRole("status")).toContainText("Product created");
  const productUrl = page.url().split("?")[0];

  // English for the United Kingdom, in a shop that is not read in English
  // alone.
  await page.goto(`/t/${slug}/languages`);
  const form = page.locator("form[data-shop-languages]");
  const countries = form.locator("[data-language-countries]");
  await expect(countries).toHaveAttribute("data-language-countries", "0");
  await form.getByLabel("Main language").selectOption("fr");
  // A language without its country adds nothing.
  await form.getByLabel("Add a language").selectOption("en");
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("alert").first()).toContainText("both a language and a country");
  await form.getByLabel("Main language").selectOption("fr");
  await form.getByLabel("Add a language").selectOption("en");
  await form.getByLabel("as read in").selectOption("GB");
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(countries).toHaveAttribute("data-language-countries", "1");
  const british = form.locator("[data-language-country=en-gb]");
  await expect(british).toContainText("English (United Kingdom)");
  await expect(british).toContainText("/en-gb/…");
  await expect(british).toContainText("en-GB");
  await expect(british.getByRole("checkbox")).toBeChecked();
  await expect(form.getByRole("checkbox", { name: "English", exact: true })).not.toBeChecked();

  // The product has a card for what English says, shared by its
  // countries, and one for what the United Kingdom says differently.
  await page.goto(productUrl);
  await page.getByRole("navigation", { name: "Product sections" }).getByRole("link", { name: "Translations" }).click();
  const english = page.locator('[data-translation="en"]');
  const uk = page.locator('[data-translation="en-gb"]');
  await expect(english).toHaveAttribute("data-translation-state", "none");
  await expect(uk).toHaveAttribute("data-translation-state", "none");
  await expect(uk).toContainText("read what English says");
  // A country has no address of its own, and its name may stay empty.
  await expect(uk.getByLabel("Address in this language")).toHaveCount(0);
  await uk.getByLabel("Translated description", { exact: true }).fill("Three storeys of sisal.");
  await uk.getByRole("button", { name: "Save translation" }).click();
  await expect(page.getByRole("status")).toContainText("Translation saved");
  await expect(uk).toHaveAttribute("data-translation-state", "set");
  await expect(uk).toContainText("what is left empty is read in English");
  await expect(uk.getByLabel("Translated name")).toHaveValue("");
  await expect(uk.getByLabel("Translated description", { exact: true })).toHaveValue("Three storeys of sisal.");
  await expect(english).toHaveAttribute("data-translation-state", "none");

  // Taken off, the country keeps what it said for the day it comes back.
  await page.goto(`/t/${slug}/languages`);
  await british.getByRole("checkbox").uncheck();
  await form.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(countries).toHaveAttribute("data-language-countries", "0");
});
