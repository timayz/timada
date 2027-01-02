import { expect, test } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { addShippingMethod } from "./shop";
import { publishProduct } from "./storefront";
import { createTenant, uniqueTenant } from "./tenants";

// The tuning of a shop's first campaign, as far as a browser reaches it
// without three weeks of numbers: the page waits for a campaign, the
// thresholds a round decides on are the shop's to set, and a product is
// kept out of ads by hand as a round would propose it. What a round reads,
// proposes and changes at Google Ads is covered by the dashboard's own
// tests against a stand-in (dashboard/src/tuning/tests.rs).

test("a shop sets its tuning thresholds and keeps a product out of ads", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("tuning"));
  const shop = uniqueTenant("Tuning");
  await createTenant(page, shop.name);

  // Reached from the campaigns; nothing to tune before a campaign.
  await page.goto(`/t/${shop.slug}/ads/campaigns`);
  await page.getByRole("link", { name: "Tuning", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/ads/tuning$`));
  await expect(page.locator("[data-tuning]")).toHaveAttribute("data-tuning", "waits");
  await expect(page.locator("[data-tuning-waits]")).toContainText("no Shopping campaign in FR yet");
  await expect(page.getByRole("button", { name: "Prepare a round" })).toHaveCount(0);

  // The defaults, then the shop's own.
  const thresholds = page.locator("[data-tuning-thresholds]");
  await expect(thresholds.getByLabel("Days read")).toHaveValue("21");
  await expect(thresholds.getByLabel("Clicks before a bid moves")).toHaveValue("100");
  await expect(thresholds.getByLabel("Bid step")).toHaveValue("0.02");
  await expect(thresholds.getByLabel("A round every so many days")).toHaveValue("0");
  await thresholds.getByLabel("Clicks before a bid moves").fill("60");
  await thresholds.getByLabel("Bid step").fill("0,03");
  await thresholds.getByLabel("A round every so many days").fill("14");
  await thresholds.getByRole("button", { name: "Save the thresholds" }).click();
  await expect(page.getByRole("status")).toContainText("Thresholds saved.");
  await expect(thresholds.getByLabel("Clicks before a bid moves")).toHaveValue("60");
  await expect(thresholds.getByLabel("Bid step")).toHaveValue("0.03");
  await expect(thresholds.getByLabel("A round every so many days")).toHaveValue("14");
  // By itself a round comes a week apart at least.
  await thresholds.getByLabel("A round every so many days").fill("3");
  await thresholds.getByRole("button", { name: "Save the thresholds" }).click();
  await expect(page.getByRole("alert")).toContainText("A threshold is a whole number within its range");
  await expect(thresholds.getByLabel("A round every so many days")).toHaveValue("14");

  // A product kept out of ads stays in the shop.
  await page.goto(`/t/${shop.slug}/products`);
  await page.getByLabel("Name").fill("Arbre a chat");
  await page.getByRole("button", { name: "Create product" }).click();
  await expect(page.getByRole("status")).toContainText("Product created.");
  const productUrl = page.url().split("?")[0];
  await page.goto(`${productUrl}?tab=shopping`);
  const ads = page.locator("[data-product-ads]");
  await expect(ads).toHaveAttribute("data-product-ads", "in");
  await ads.getByLabel("Keep it out of ads").check();
  await ads.getByRole("button", { name: "Save ads" }).click();
  await expect(page.getByRole("status")).toContainText("Kept out of ads.");
  await expect(ads).toHaveAttribute("data-product-ads", "out");
  await ads.getByLabel("Keep it out of ads").uncheck();
  await ads.getByRole("button", { name: "Save ads" }).click();
  await expect(page.getByRole("status")).toContainText("It may be advertised.");
  await expect(ads).toHaveAttribute("data-product-ads", "in");
});

// A product kept out of one country's ads (#1218, #1235): the box of a
// country is offered once the country has feeds of its own, and its feeds
// alone say so.
test("a product is kept out of one country's ads where the country has a feed", async ({ page, request }) => {
  await registerWithEmail(page, uniqueEmail("tuning"));
  const shop = uniqueTenant("Tuning");
  await createTenant(page, shop.name);
  const productUrl = await publishProduct(page, shop.slug, "Arbre a chat", "49.00");
  await addShippingMethod(page, shop.slug, "Colis suivi", "4,90", "France FR");
  await addShippingMethod(page, shop.slug, "Paket", "6,90", "Germany DE");

  // The shop never chose its languages: its one feed is every country's,
  // and a country has no box.
  await page.goto(`${productUrl}?tab=shopping`);
  const ads = page.locator("[data-product-ads]");
  const countries = ads.getByRole("group", { name: "Keep it out of the ads of one country" });
  await expect(ads.getByLabel("Keep it out of ads, in every country")).not.toBeChecked();
  await expect(countries).toHaveCount(0);
  await expect(ads.locator("[data-product-ads-one-feed]")).toContainText("A country with no feed of its own has no box here");

  // With its languages chosen, each country it delivers to has its feeds.
  await page.goto(`/t/${shop.slug}/languages`);
  const languages = page.locator("form[data-shop-languages]");
  await languages.getByLabel("Main language").selectOption("fr");
  await languages.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await page.goto(`${productUrl}?tab=shopping`);
  await expect(ads.locator("[data-product-ads-one-feed]")).toHaveCount(0);
  await expect(countries.getByRole("checkbox")).toHaveCount(2);
  await countries.getByLabel("Germany").check();
  await ads.getByRole("button", { name: "Save ads" }).click();
  await expect(page.getByRole("status")).toContainText("Kept out of the ads of the countries ticked.");
  await expect(ads).toHaveAttribute("data-product-ads", "in");
  await expect(ads).toHaveAttribute("data-product-ads-out-in", "DE");
  await expect(countries.getByLabel("Germany")).toBeChecked();
  await expect(countries.getByLabel("France")).not.toBeChecked();

  // Germany's feed marks it on the label for campaigns, France's does not.
  await page.goto(`/t/${shop.slug}/api-keys`);
  await page.getByLabel("Where shoppers find the shop").fill("https://shop.example");
  await page.getByRole("button", { name: "Save address" }).click();
  await page.goto(`/t/${shop.slug}/feed`);
  await page.getByLabel("Label for campaigns").selectOption({ label: "Custom label 0" });
  await page.getByRole("button", { name: "Save the label" }).click();
  await expect(page.getByRole("status")).toContainText("Label saved.");
  await page.getByRole("button", { name: "Open the feed" }).click();
  await expect(page.getByRole("status")).toContainText("The feed is open at a new address.");
  const market = (code: string) =>
    page.locator(`[data-feed-market="${code}"] [data-feed-market-address="google"]`).inputValue();
  const german = await market("de-fr");
  const french = await market("fr-fr");
  const marked = "<g:custom_label_0>no_ads</g:custom_label_0>";
  await expect(async () => {
    const answer = await request.get(german);
    expect(answer.status()).toBe(200);
    expect(await answer.text()).toContain(marked);
  }).toPass({ timeout: 15_000 });
  const there = await (await request.get(french)).text();
  expect(there).toContain("<g:title>Arbre a chat</g:title>");
  expect(there).not.toContain(marked);

  // Let back in, Germany's feed shows it as France's does.
  await page.goto(`${productUrl}?tab=shopping`);
  await countries.getByLabel("Germany").uncheck();
  await ads.getByRole("button", { name: "Save ads" }).click();
  await expect(page.getByRole("status")).toContainText("It may be advertised.");
  await expect(ads).toHaveAttribute("data-product-ads-out-in", "");
  await expect(async () => {
    expect(await (await request.get(german)).text()).not.toContain(marked);
  }).toPass({ timeout: 15_000 });
});
