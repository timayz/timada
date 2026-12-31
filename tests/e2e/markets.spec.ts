import { expect, test, type Page } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { invite, inviteLink } from "./invitations";
import { productTab } from "./forms";
import { addShippingMethod } from "./shop";
import { createTenant, uniqueTenant } from "./tenants";

// Markets: an owner prices a country apart under /t/{slug}/markets. A
// product's price there is worked out from the shop's by the country's rule
// (a saga, a moment behind), or typed on the product's "Prices by country"
// tab. Germany is priced in euros here, so no exchange rate is read. A
// checkout offer gets a price of its own there the same way, on the Offers
// page.

/// Creates a product priced at `amount` and returns its address.
async function pricedProduct(page: Page, slug: string, name: string, amount: string): Promise<string> {
  await page.goto(`/t/${slug}/products`);
  await page.getByLabel("Name").fill(name);
  await page.getByRole("button", { name: "Create product" }).click();
  await expect(page.getByRole("status")).toContainText("Product created.");
  await page.getByLabel("Price").fill(amount);
  await page.getByRole("button", { name: "Set price" }).click();
  await expect(page.getByRole("status")).toContainText("Price set.");
  return page.url().split("?")[0];
}

test("an owner prices a country apart, and types a product's price there", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Market Shop");
  await createTenant(page, name);
  const productUrl = await pricedProduct(page, slug, "Blue Mug", "49,90");

  // No market yet: the product has no prices by country.
  await expect(
    page.getByRole("navigation", { name: "Product sections" }).getByRole("link", { name: "Prices by country" }),
  ).toHaveCount(0);

  await page.getByRole("link", { name: "Markets", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/t/${slug}/markets$`));
  await expect(page.getByText("No country is priced apart: every shopper pays the shop's price.")).toBeVisible();

  // A multiplier that is none is refused.
  await page.getByLabel("Country").selectOption("DE");
  await page.getByLabel("Multiplier").fill("9");
  await page.getByRole("button", { name: "Price this country apart" }).click();
  await expect(page.getByRole("alert")).toContainText("A multiplier is a number from 0.50 to 5.00");

  // Germany, a tenth dearer, on whole prices, in its own currency.
  await page.getByLabel("Country").selectOption("DE");
  await page.getByLabel("Multiplier").fill("1,10");
  await page.getByLabel("Prices end").selectOption("whole");
  await page.getByRole("button", { name: "Price this country apart" }).click();
  await expect(page.getByRole("status")).toContainText("Country priced apart.");
  const germany = page.locator('[data-market="DE"]');
  await expect(germany.locator("[data-market-currency]")).toHaveText("EUR");
  await expect(germany.locator("[data-market-multiplier]")).toHaveText("× 1.10");
  await expect(germany.locator("[data-market-ending]")).toHaveText("Whole (44.00)");

  // 49.90 € a tenth dearer is 54.89 €, sold 55 €: worked out a moment later.
  await page.goto(productUrl);
  await productTab(page, "Prices by country");
  const card = page.locator('[data-country-prices="DE"]');
  const row = card.locator("[data-country-row]");
  await expect(async () => {
    await page.reload();
    await expect(row.locator("[data-country-price]")).toHaveText("55.00 €");
  }).toPass({ timeout: 20_000 });
  await expect(row.locator("[data-country-set]")).toHaveText("By the rule");

  // A reduction with no price above it is refused.
  await card.getByLabel("Price of Blue Mug in Germany").fill("52,90");
  await card.getByLabel("Price Blue Mug is reduced from in Germany").fill("50");
  await card.getByRole("button", { name: "Save prices in Germany" }).click();
  await expect(page.getByRole("alert")).toContainText("A price a reduction is shown against is above the price");

  // A typed price stands before the one worked out.
  await card.getByLabel("Price of Blue Mug in Germany").fill("52,90");
  await card.getByLabel("Price Blue Mug is reduced from in Germany").fill("59,90");
  await card.getByRole("button", { name: "Save prices in Germany" }).click();
  await expect(page.getByRole("status")).toContainText("Prices saved.");
  await expect(row.locator("[data-country-price]")).toHaveText("52.90 € 59.90 €");
  await expect(row.locator("[data-country-set]")).toHaveText("By hand");
  await expect(card.getByLabel("Price of Blue Mug in Germany")).toHaveValue("52.90");

  // Left empty, it goes back to the rule's.
  await card.getByLabel("Price of Blue Mug in Germany").fill("");
  await card.getByLabel("Price Blue Mug is reduced from in Germany").fill("");
  await card.getByRole("button", { name: "Save prices in Germany" }).click();
  await expect(page.getByRole("status")).toContainText("Prices saved.");
  await expect(row.locator("[data-country-price]")).toHaveText("55.00 €");
  await expect(row.locator("[data-country-set]")).toHaveText("By the rule");

  // The country pays the shop's price again: the tab goes.
  await page.goto(`/t/${slug}/markets`);
  await page.getByRole("button", { name: "Stop pricing Germany apart" }).click();
  await expect(page.getByRole("status")).toContainText("The country pays the shop's price again.");
  await expect(page.locator("[data-market]")).toHaveCount(0);
  await page.goto(productUrl);
  await expect(
    page.getByRole("navigation", { name: "Product sections" }).getByRole("link", { name: "Prices by country" }),
  ).toHaveCount(0);
});

test("an offer costs a price of its own in a country priced apart", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Offer Market Shop");
  await createTenant(page, name);
  await pricedProduct(page, slug, "Tracker", "30,00");

  // One tracker at 12 €, while the rest of the cart is worth 50 €.
  // The picker lists the product once its read model has it, priced.
  await expect(async () => {
    await page.goto(`/t/${slug}/offers`);
    await expect(page.getByLabel("Item").locator("option", { hasText: "Tracker (30.00 €)" })).toHaveCount(1, {
      timeout: 1000,
    });
  }).toPass({ timeout: 15_000 });
  await page.getByLabel("Item").selectOption({ label: "Tracker (30.00 €)" });
  await page.getByLabel("Offer price").fill("12");
  await page.getByLabel("Only when the rest of the cart is worth at least (optional)").fill("50");
  await page.getByRole("button", { name: "Create offer" }).click();
  await expect(page.getByRole("status")).toContainText("Offer created.");
  // No market: the offer costs the same everywhere.
  await expect(page.locator("[data-offer-countries]")).toHaveCount(0);

  // Germany, a tenth dearer, on whole prices, in its own currency.
  await page.goto(`/t/${slug}/markets`);
  await page.getByLabel("Country").selectOption("DE");
  await page.getByLabel("Multiplier").fill("1,10");
  await page.getByLabel("Prices end").selectOption("whole");
  await page.getByRole("button", { name: "Price this country apart" }).click();
  await expect(page.getByRole("status")).toContainText("Country priced apart.");

  // 12 € a tenth dearer is 13.20 €, sold 14 €, from 55 €: worked out a
  // moment later.
  await page.goto(`/t/${slug}/offers`);
  const row = page.locator('[data-offer-country="Tracker:DE"]');
  await expect(async () => {
    await page.reload();
    await expect(row.locator("[data-offer-country-price]")).toHaveText("14.00 €");
  }).toPass({ timeout: 20_000 });
  await expect(row).toContainText("Germany");
  await expect(row).toContainText("55.00 €");
  await expect(row.locator("[data-offer-country-set]")).toHaveText("By the rule");

  // A price that is none is refused.
  const typed = page.getByLabel("Price of the offer on Tracker in Germany (EUR)");
  const save = page.getByRole("button", { name: "Save the price of the offer on Tracker in Germany" });
  await typed.fill("0");
  await save.click();
  await expect(page.getByRole("alert")).toContainText("Enter the offer price as a number above 0");

  // A typed price stands before the one worked out.
  await typed.fill("12,50");
  await save.click();
  await expect(page.getByRole("status")).toContainText("Offer price saved.");
  await expect(row.locator("[data-offer-country-price]")).toHaveText("12.50 €");
  await expect(row.locator("[data-offer-country-set]")).toHaveText("By hand");
  await expect(typed).toHaveValue("12.50");

  // Left empty, it goes back to the rule's.
  await typed.fill("");
  await save.click();
  await expect(page.getByRole("status")).toContainText("Offer price saved.");
  await expect(row.locator("[data-offer-country-price]")).toHaveText("14.00 €");
  await expect(row.locator("[data-offer-country-set]")).toHaveText("By the rule");
});

// #1103: opening a country in a currency none of the shipping methods that
// reach it is in would stop its sales, so the page says it and asks first;
// a country already priced apart is changed from its present rule, never
// from a blank form.
test("a country's rule is changed from what it is, and a change that stops its sales asks first", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Market Shop");
  await createTenant(page, name);
  await addShippingMethod(page, slug, "Standard", "4.90", "Switzerland CH");

  // Switzerland in its own currency: the one method that reaches it is in
  // euros. Nothing is opened yet.
  await page.goto(`/t/${slug}/markets`);
  await page.getByLabel("Country").selectOption("CH");
  await page.getByLabel("Multiplier").fill("1,15");
  await page.getByLabel("Prices end").selectOption("99");
  await page.getByRole("button", { name: "Price this country apart" }).click();
  await expect(page).toHaveURL(/ask=1/);
  const ask = page.locator("[data-market-ask]");
  await expect(ask.locator("[data-market-stops]")).toContainText("No shopper there can check out any more");
  await expect(ask.locator("[data-market-stops]")).toContainText("Standard (EUR)");
  await expect(page.locator('[data-market="CH"]')).toHaveCount(0);
  await expect(page.getByLabel("Currency")).toHaveValue("CHF");
  await expect(page.getByLabel("Multiplier")).toHaveValue("1,15");

  // In euros instead, its shoppers go on checking out.
  await page.getByLabel("Currency").selectOption("EUR");
  await page.getByRole("button", { name: "Yes, price it this way" }).click();
  await expect(page.getByRole("status")).toContainText("Country priced apart.");
  await expect(page.getByRole("status")).toContainText("Delivered there by Standard.");
  const row = page.locator('[data-market="CH"]');
  await expect(row.locator("[data-market-currency]")).toHaveText("EUR");
  await expect(row.locator("[data-market-multiplier]")).toHaveText("× 1.15");
  await expect(row.locator("[data-market-ending]")).toHaveText("In .99 (43.99)");
  await expect(row.locator("[data-market-reach]")).toHaveText("Standard");

  // The blank form on a country already open changes nothing: it comes
  // back open on the rule in force.
  await page.getByLabel("Country").selectOption("CH");
  await page.getByLabel("Currency").selectOption("EUR");
  await page.getByLabel("Prices end").selectOption("90");
  await page.getByRole("button", { name: "Price this country apart" }).click();
  await expect(page.getByRole("status")).toContainText("Switzerland is priced apart already");
  await expect(page.getByLabel("Multiplier")).toHaveValue("1.15");
  await expect(page.getByLabel("Prices end")).toHaveValue("99");
  await expect(row.locator("[data-market-multiplier]")).toHaveText("× 1.15");
  await expect(row.locator("[data-market-ending]")).toHaveText("In .99 (43.99)");

  // Its ending alone, from its Change link: the multiplier stays.
  await page.goto(`/t/${slug}/markets`);
  await row.getByRole("link", { name: "Change how Switzerland is priced" }).click();
  await expect(page.getByLabel("Currency")).toHaveValue("EUR");
  await expect(page.getByLabel("Multiplier")).toHaveValue("1.15");
  await page.getByLabel("Prices end").selectOption("90");
  await page.getByRole("button", { name: "Change the rule" }).click();
  await expect(page.getByRole("status")).toContainText("Country priced apart.");
  await expect(row.locator("[data-market-multiplier]")).toHaveText("× 1.15");
  await expect(row.locator("[data-market-ending]")).toHaveText("In .90 (43.90)");

  // To francs: what was typed in euros would be forgotten, and its sales
  // stop. Said first; left there, nothing changed.
  await row.getByRole("link", { name: "Change how Switzerland is priced" }).click();
  await page.getByLabel("Currency").selectOption("CHF");
  await page.getByRole("button", { name: "Change the rule" }).click();
  await expect(ask.locator("[data-market-forgets]")).toContainText("they were typed in EUR");
  await expect(ask.locator("[data-market-stops]")).toContainText("Standard (EUR)");
  await page.getByRole("link", { name: "Cancel" }).click();
  await expect(row.locator("[data-market-currency]")).toHaveText("EUR");
});

test("a member who reads the products reads the markets, without their forms", async ({ browser, request }) => {
  const ownerContext = await browser.newContext();
  const owner = await ownerContext.newPage();
  await registerWithEmail(owner, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Read Markets");
  await createTenant(owner, name);
  await owner.goto(`/t/${slug}/markets`);
  await owner.getByLabel("Country").selectOption("DE");
  await owner.getByLabel("Multiplier").fill("1,10");
  await owner.getByRole("button", { name: "Price this country apart" }).click();
  await expect(owner.getByRole("status")).toContainText("Country priced apart.");

  await owner.getByRole("link", { name: "Roles", exact: true }).click();
  const define = owner.locator("form", { has: owner.getByRole("button", { name: "Define role" }) });
  await define.getByLabel("Role name").fill("reader");
  await define.getByLabel("Label").fill("Reader");
  await define.getByLabel(/See the products/).check();
  await define.getByRole("button", { name: "Define role" }).click();
  await expect(owner.getByRole("status")).toContainText("Role defined.");
  const readerEmail = uniqueEmail("reader");
  await owner.getByRole("link", { name: "Members", exact: true }).click();
  await invite(owner, readerEmail, "Reader");
  const link = await inviteLink(request, readerEmail);

  const readerContext = await browser.newContext();
  const reader = await readerContext.newPage();
  await registerWithEmail(reader, readerEmail);
  await reader.goto(link);
  await reader.getByRole("button", { name: "Accept the invitation" }).click();
  await expect(reader).toHaveURL(new RegExp(`/t/${slug}`));

  // The menu's entry opens: the country and its rule, and nothing to press.
  await reader.getByRole("link", { name: "Markets", exact: true }).click();
  await expect(reader).toHaveURL(new RegExp(`/t/${slug}/markets$`));
  const germany = reader.locator('[data-market="DE"]');
  await expect(germany.locator("[data-market-multiplier]")).toHaveText("× 1.10");
  await expect(germany.locator("[data-market-basis]")).toHaveText("The shop's price");
  await expect(germany.getByRole("button")).toHaveCount(0);
  await expect(reader.getByRole("link", { name: "Price a country apart" })).toHaveCount(0);
  await expect(germany.getByRole("link", { name: /Change how/ })).toHaveCount(0);
  await expect(reader.locator("[data-market-form]")).toHaveCount(0);

  await ownerContext.close();
  await readerContext.close();
});
