import { expect, test, type APIRequestContext, type Page } from "@playwright/test";
import { FakeAliexpress, PRODUCT_ID } from "./aliexpress";
import { FakeDataforseo } from "./dataforseo";
import { mailCountOf, mailTo, registerWithEmail, unescapeSlashes, uniqueEmail } from "./email";
import { productTab } from "./forms";
import { StorefrontApp, mintKey } from "./storefront";
import { FakeStripe, fakeStripeJs, stripeSignature } from "./stripe";
import { createTenant, setLegalIdentity, uniqueTenant } from "./tenants";

// AliExpress end to end against a stand-in (aliexpress.ts): the platform's
// app (config/e2e.toml) acts for the buyer account a company connects on its
// page; a merchant then chooses what the shop buys in, imports a product by
// its address (a draft with its options, pictures, stock and prices by the
// shop's rule), then reads it again: stock and price follow AliExpress, and a
// product AliExpress stops selling is taken off sale.

/// The rule a tenant is created with, as the page reads it.
const USUAL_RATES =
  "Up to 10.00 €: cost ×3.00, up to .90 · Up to 25.00 €: cost ×2.50, up to .90 · Up to 50.00 €: cost ×2.20, up to .90 · Up to 100.00 €: cost ×1.80, up to .90 · Up to 250.00 €: cost ×1.50, up to .90 · above: cost ×1.30, up to .90";

/// One rule for every cost in place of the rates a tenant is created with:
/// their rows left blank are dropped.
async function oneRule(page: Page, multiplier: string, rounding: string) {
  for (const band of [1, 2, 3, 4, 5]) {
    await page.getByLabel(`Band ${band}: costs up to`).fill("");
    await page.getByLabel(`Band ${band}: multiplier`).fill("");
  }
  await page.getByLabel("Multiply the cost by").fill(multiplier);
  await page.getByLabel("Round", { exact: true }).selectOption(rounding);
}

test("a merchant imports an AliExpress product and keeps it in step", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    await registerWithEmail(page, uniqueEmail("merchant"));
    const { name, slug } = uniqueTenant("Ali Shop");
    await createTenant(page, name);

    await page.getByRole("link", { name: "AliExpress", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`/t/${slug}/aliexpress$`));
    await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "none");
    await expect(page.locator("[data-aliexpress-company]")).toContainText("Not linked");
    await expect(page.locator("[data-aliexpress-rule]")).toHaveText(USUAL_RATES);
    await expect(page.getByLabel("AliExpress product")).toHaveCount(0);

    // The shop sells as a company; its owner connects the company's buyer
    // account, which says yes on AliExpress.
    const company = await setLegalIdentity(page, slug);
    await page.goto(company.companyUrl);
    await expect(page.locator("[data-company-aliexpress]")).toHaveAttribute("data-company-aliexpress", "none");
    await page.getByRole("button", { name: "Connect the AliExpress account" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress account connected.");
    await expect(page.locator("[data-company-aliexpress]")).toHaveAttribute("data-company-aliexpress", "connected");
    await expect(page.locator("[data-aliexpress-account]")).toHaveText("shop@example.org");

    // The shop's market: a rule that is not one is refused; then saved.
    await page.goto(`/t/${slug}/aliexpress`);
    await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "none");
    await expect(page.locator("[data-aliexpress-account]")).toHaveText("shop@example.org");
    await page.getByLabel("Ships to (country)").fill("FR");
    await page.getByLabel("Worded in (language)").fill("fr");
    await page.getByLabel("Multiply the cost by").fill("0.5");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page).toHaveURL(/error=invalid_pricing_rule/);

    // The form shows the rates the tenant was created with; saved as they
    // are, they stay the shop's rule.
    await expect(page.getByLabel("Band 1: costs up to")).toHaveValue("10.00");
    await expect(page.getByLabel("Band 1: multiplier")).toHaveValue("3.00");
    await expect(page.getByLabel("Band 1: rounding")).toHaveValue("90");
    await expect(page.getByLabel("Band 5: costs up to")).toHaveValue("250.00");
    await expect(page.getByLabel("Band 5: multiplier")).toHaveValue("1.50");
    await expect(page.getByLabel("Multiply the cost by")).toHaveValue("1.30");
    await expect(page.getByLabel("Round", { exact: true })).toHaveValue("90");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress settings saved.");
    await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "connected");
    await expect(page.locator("[data-aliexpress-rule]")).toHaveText(USUAL_RATES);

    // One rule for every cost, in their place.
    await oneRule(page, "2", "99");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress settings saved.");
    await expect(page.locator("[data-aliexpress-rule]")).toHaveText("Cost ×2.00, up to .99");

    // Cheap items take a higher rate: a band up to 5.00 at ×3, the rest as
    // before. A band without a rule is refused; one ending where another
    // does too.
    await page.getByLabel("New band: costs up to").fill("5");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page).toHaveURL(/error=invalid_pricing_rule/);
    await page.getByLabel("New band: costs up to").fill("5");
    await page.getByLabel("New band: multiplier").fill("3");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress settings saved.");
    await expect(page.locator("[data-aliexpress-rule]")).toHaveText(
      "Up to 5.00 €: cost ×3.00 · above: cost ×2.00, up to .99",
    );
    await expect(page.getByLabel("Band 1: costs up to")).toHaveValue("5.00");
    await expect(page.getByLabel("Band 1: multiplier")).toHaveValue("3.00");
    await expect(page.getByLabel("New band: costs up to")).toHaveValue("");
    await page.getByLabel("New band: costs up to").fill("5");
    await page.getByLabel("New band: multiplier").fill("4");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page).toHaveURL(/error=invalid_pricing_rule/);
    await expect(page.locator("[data-aliexpress-rule]")).toHaveText(
      "Up to 5.00 €: cost ×3.00 · above: cost ×2.00, up to .99",
    );

    // An address that is not an item's is refused; an item's is imported.
    await page.goto(`/t/${slug}/aliexpress?tab=products`);
    await page.getByLabel("AliExpress product").fill("https://example.com/p/12");
    await page.getByRole("button", { name: "Import", exact: true }).click();
    await expect(page).toHaveURL(/error=invalid_aliexpress_product/);
    await page.getByLabel("AliExpress product").fill(`https://fr.aliexpress.com/item/${PRODUCT_ID}.html?spm=e2e`);
    await page.getByRole("button", { name: "Import", exact: true }).click();
    await expect(page.getByRole("status")).toContainText("Import started");
    const row = page.locator(`[data-aliexpress-link="${PRODUCT_ID}"]`);
    await expect(row).toHaveAttribute("data-link-status", "linked", { timeout: 20_000 });

    // A draft with both colours, their pictures and stock, priced by the
    // rule: rose costs 4.31, in the band; blue 5.50, above it, holds the 15.00
    // the band ends at, up to .99.
    await row.getByRole("link", { name: "Open" }).click();
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Cat Tunnel Deluxe");
    const productUrl = page.url().split("?")[0];
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "draft");
    // The days the delivery service takes come from AliExpress, not a form.
    await expect(page.locator("[data-delivery-days]")).toHaveAttribute("data-delivery-days", "7–12 days");
    await expect(page.getByLabel("Shortest delivery, in days")).toHaveCount(0);
    await productTab(page, "Pictures");
    await expect(page.locator("[data-image]")).toHaveCount(4);
    await productTab(page, "Options & variants");
    const rose = page.locator("[data-variant]", { hasText: "Colour: Rose" });
    const blue = page.locator("[data-variant]", { hasText: "Colour: Blue" });
    // 120 left is plenty, counted as 20.
    await expect(rose.locator("[data-stock]")).toHaveAttribute("data-stock", "20");
    await expect(blue.locator("[data-stock]")).toHaveAttribute("data-stock", "0");
    await expect(rose.getByLabel("Price of Colour: Rose")).toHaveValue("12.93");
    await expect(blue.getByLabel("Price of Colour: Blue")).toHaveValue("15.99");
    await productTab(page, "AliExpress");
    await expect(page.locator("[data-product-aliexpress]")).toHaveAttribute("data-product-aliexpress", PRODUCT_ID);
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");

    // AliExpress has fewer roses, dearer: the next read follows.
    aliexpress.sku("12000037001").stock = 7;
    aliexpress.sku("12000037001").price = "6.00";
    await productTab(page, "AliExpress");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("Read again from AliExpress.");
    await productTab(page, "Options & variants");
    await expect(rose.locator("[data-stock]")).toHaveAttribute("data-stock", "7");
    await expect(rose.getByLabel("Price of Colour: Rose")).toHaveValue("15.99");

    // Its own rule, from the product page, applies at the next read.
    await productTab(page, "AliExpress");
    await page.getByLabel("Its own rule: multiply the cost by").fill("3");
    await page.getByRole("button", { name: "Save rule" }).click();
    await expect(page.getByRole("status")).toContainText("Price rule saved");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("Read again from AliExpress.");
    await productTab(page, "Options & variants");
    await expect(rose.getByLabel("Price of Colour: Rose")).toHaveValue("18.00");

    // AliExpress stops selling it: nothing left, and off sale.
    aliexpress.offline = true;
    await productTab(page, "AliExpress");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("taken off sale");
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "draft");
    await expect(page.locator("[data-product-aliexpress]")).toHaveAttribute("data-aliexpress-offline");
    await productTab(page, "Options & variants");
    await expect(rose.locator("[data-stock]")).toHaveAttribute("data-stock", "0");

    // Importing it again is refused; every call was signed with the secret.
    await page.goto(`/t/${slug}/aliexpress`);
    await page.getByLabel("AliExpress product").fill(PRODUCT_ID);
    await page.getByRole("button", { name: "Import", exact: true }).click();
    await expect(page).toHaveURL(/error=aliexpress_already_linked/);

    // Archived, the product is no longer kept in step, and the item can be
    // imported again: a fresh draft.
    await page.goto(productUrl);
    await page.getByRole("button", { name: "Archive" }).click();
    await expect(page.getByRole("status")).toContainText("Product archived.");
    await page.goto(`${productUrl}?tab=aliexpress`);
    await expect(page.locator("[data-product-aliexpress]")).toHaveCount(0, { timeout: 10_000 });
    await page.goto(`/t/${slug}/aliexpress`);
    await expect(row).toHaveAttribute("data-link-status", "unlinked", { timeout: 10_000 });
    aliexpress.offline = false;
    await page.getByLabel("AliExpress product").fill(PRODUCT_ID);
    await page.getByRole("button", { name: "Import", exact: true }).click();
    await expect(page.getByRole("status")).toContainText("Import started");
    await expect(row).toHaveAttribute("data-link-status", "linked", { timeout: 20_000 });
    await row.getByRole("link", { name: "Open" }).click();
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Cat Tunnel Deluxe");
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "draft");
    expect(page.url()).not.toBe(productUrl);
    expect(aliexpress.badSignatures).toBe(0);
    expect(aliexpress.calls).toContain("/auth/token/create");
    expect(aliexpress.calls.filter((call) => call === "aliexpress.ds.product.get").length).toBeGreaterThanOrEqual(4);
  } finally {
    await aliexpress.stop();
  }
});

test("a merchant adds the combinations AliExpress gained as variants, or ignores them", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    await productTab(page, "Options & variants");
    await expect(page.locator("[data-variant]")).toHaveCount(2);
    await productTab(page, "AliExpress");
    await expect(page.locator("[data-aliexpress-found]")).toHaveCount(0);

    // AliExpress now sells green and grey too: the next read offers them.
    aliexpress.skus.push({ id: "12000037003", colour: "Green", price: "3.00", stock: 9 });
    aliexpress.skus.push({ id: "12000037004", colour: "Grey", price: "3.50", stock: 4 });
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("Read again from AliExpress.");
    const green = page.locator('[data-aliexpress-new="12000037003"]');
    const grey = page.locator('[data-aliexpress-new="12000037004"]');
    await expect(green).toContainText("Colour: Green");
    await expect(grey).toContainText("Colour: Grey");
    await expect(page.getByRole("button", { name: "Add all 2" })).toBeVisible();

    // The shop's list says there is something new.
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.goto(`/t/${slug}/aliexpress`);
    await expect(page.locator(`[data-aliexpress-link="${PRODUCT_ID}"] [data-link-new]`)).toHaveAttribute(
      "data-link-new",
      "2",
      { timeout: 10_000 },
    );
    await page.goto(`${productUrl}?tab=aliexpress`);

    // Grey is ignored, then offered again; green is added.
    await page.getByRole("button", { name: "Ignore Colour: Grey" }).click();
    await expect(page.getByRole("status")).toContainText("No longer offered.");
    await expect(grey).toHaveCount(0);
    await expect(page.locator('[data-aliexpress-ignored-sku="12000037004"]')).toHaveCount(1);
    await page.locator("[data-aliexpress-ignored] summary").click();
    await page.getByRole("button", { name: "Offer Colour: Grey again" }).click();
    await expect(page.getByRole("status")).toContainText("Offered again.");
    await expect(grey).toHaveCount(1);

    await page.getByRole("button", { name: "Add Colour: Green as a variant" }).click();
    await expect(page.getByRole("status")).toContainText("1 combination added as a variant.");
    await expect(green).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Add all 2" })).toHaveCount(0);
    await productTab(page, "Options & variants");
    const variant = page.locator("[data-variant]", { hasText: "Colour: Green" });
    await expect(variant.locator("[data-stock]")).toHaveAttribute("data-stock", "9");
    await expect(variant.getByLabel("Price of Colour: Green")).toHaveValue("6.00");

    // The next read counts green like the others.
    aliexpress.sku("12000037003").stock = 3;
    await productTab(page, "AliExpress");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("Read again from AliExpress.");
    await productTab(page, "Options & variants");
    await expect(variant.locator("[data-stock]")).toHaveAttribute("data-stock", "3");
    await expect(page.locator("[data-variant]")).toHaveCount(3);
  } finally {
    await aliexpress.stop();
  }
});

/// A shop selling as a company whose account is connected to the stand-in,
/// with its market set; its slug.
async function connectedShop(page: Page, tenant: string, owner = uniqueEmail("merchant")): Promise<string> {
  await registerWithEmail(page, owner);
  const { name, slug } = uniqueTenant(tenant);
  await createTenant(page, name);
  const company = await setLegalIdentity(page, slug);
  await page.goto(company.companyUrl);
  await page.getByRole("button", { name: "Connect the AliExpress account" }).click();
  await expect(page.locator("[data-company-aliexpress]")).toHaveAttribute("data-company-aliexpress", "connected");
  await page.goto(`/t/${slug}/aliexpress`);
  await oneRule(page, "2", "cent");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("status")).toContainText("AliExpress settings saved.");
  await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "connected");
  return slug;
}

test("two shops of one company buy through the same AliExpress account", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    const slug = await connectedShop(page, "Ali Main Shop");
    const connections = aliexpress.calls.filter((call) => call === "/auth/token/create").length;
    const pro = uniqueTenant("Ali Pro Shop");
    await createTenant(page, pro.name);

    // Linked to the same company, the second shop is connected as soon as
    // its market is set: nobody says yes on AliExpress again.
    await page.goto(`/t/${slug}/invoicing`);
    const companyUrl = (await page.locator("[data-linked-company] a").getAttribute("href")) ?? "";
    await expect(async () => {
      await page.goto(`/t/${pro.slug}/invoicing`);
      await expect(page.getByRole("button", { name: "Link" })).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 15_000 });
    await page.getByLabel("Series code (blank for the company's first tenant)").fill("pro");
    await page.getByRole("button", { name: "Link" }).click();
    await expect(page.getByRole("status")).toContainText("Linked to the company.");
    await page.goto(`/t/${pro.slug}/aliexpress`);
    await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "none");
    await expect(page.locator("[data-aliexpress-account]")).toHaveText("shop@example.org");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "connected");
    await page.getByRole("link", { name: /^Imported products/ }).click();
    await expect(page.getByLabel("AliExpress product")).toBeVisible();
    expect(aliexpress.calls.filter((call) => call === "/auth/token/create").length).toBe(connections);

    // Disconnected on the company's page, both shops lose it.
    await page.goto(companyUrl);
    await page.getByRole("button", { name: "Disconnect" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress account disconnected.");
    await expect(page.locator("[data-company-aliexpress]")).toHaveAttribute("data-company-aliexpress", "none");
    for (const shop of [slug, pro.slug]) {
      await page.goto(`/t/${shop}/aliexpress`);
      await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "configured");
      await expect(page.getByLabel("AliExpress product")).toHaveCount(0);
    }
  } finally {
    await aliexpress.stop();
  }
});

/// A shop connected to the stand-in with one product imported from it; the
/// product page's address.
async function importedShop(page: Page, aliexpress: FakeAliexpress, owner?: string): Promise<string> {
  const slug = await connectedShop(page, "Ali Sync Shop", owner);
  expect(aliexpress.calls).toContain("/auth/token/create");
  // Set up, the page opens on what was imported and the form that imports.
  await page.goto(`/t/${slug}/aliexpress`);
  await page.getByLabel("AliExpress product").fill(PRODUCT_ID);
  await page.getByRole("button", { name: "Import", exact: true }).click();
  const row = page.locator(`[data-aliexpress-link="${PRODUCT_ID}"]`);
  await expect(row).toHaveAttribute("data-link-status", "linked", { timeout: 20_000 });
  await row.getByRole("link", { name: "Open" }).click();
  return page.url().split("?")[0];
}

test("the dashboard reads imported products again on its own, and renews the account's access", async ({
  page,
}) => {
  const aliexpress = new FakeAliexpress();
  // The connection's token lives four seconds: the sweep renews it with one
  // second left, a quarter of its life.
  aliexpress.connectionTokenLifetime = 4;
  await aliexpress.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    await productTab(page, "Options & variants");
    const rose = page.locator("[data-variant]", { hasText: "Colour: Rose" });
    await expect(rose.locator("[data-stock]")).toHaveAttribute("data-stock", "20");

    // Nobody presses anything: the sweep follows AliExpress.
    aliexpress.sku("12000037001").stock = 3;
    aliexpress.sku("12000037001").price = "5.00";
    // (A read counts the stock before it prices: wait for both on one page.)
    await page.goto(`${productUrl}?tab=variants`);
    await expect(rose.locator("[data-stock]")).toHaveAttribute("data-stock", "3", { timeout: 30_000 });
    await expect(rose.getByLabel("Price of Colour: Rose")).toHaveValue("10.00", { timeout: 30_000 });
    await expect(async () => {
      expect(aliexpress.calls).toContain("/auth/token/refresh");
    }).toPass({ timeout: 15_000 });
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await aliexpress.stop();
  }
});

test("a connected shop with nothing imported still has its access renewed", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  aliexpress.connectionTokenLifetime = 4;
  await aliexpress.start();
  try {
    await connectedShop(page, "Ali Idle Shop");
    // Shops of the other specs are swept too: this one's renewal is the one
    // asked with the token its connection got.
    const issued = aliexpress.connections.at(-1);
    await expect(async () => {
      expect(aliexpress.renewedWith).toContain(issued);
    }).toPass({ timeout: 15_000 });
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await aliexpress.stop();
  }
});

test("an access AliExpress ends early is renewed at once, and one it will not renew waits for an owner", async ({
  page,
  request,
}) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    await importedShop(page, aliexpress);
    const connection = aliexpress.connections.at(-1)!;

    // AliExpress takes the token no more, a month before its time: the read
    // renews it and goes through.
    aliexpress.deadTokens.add(aliexpress.accessOf.get(connection)!);
    await productTab(page, "AliExpress");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("Read again from AliExpress.");
    expect(aliexpress.renewedWith).toContain(connection);

    // Another shop's access ends, and AliExpress refuses to renew it: the
    // read that finds out fails (this one, or the sweep's just before), and
    // the next is told the account waits for an owner.
    await page.context().clearCookies();
    const owner = uniqueEmail("merchant");
    const productUrl = await importedShop(page, aliexpress, owner);
    const slug = new URL(productUrl).pathname.split("/")[2];
    const refused = aliexpress.connections.at(-1)!;
    aliexpress.deadTokens.add(aliexpress.accessOf.get(refused)!);
    aliexpress.refusedRenewals.add(refused);
    await expect(async () => {
      await productTab(page, "AliExpress");
      await page.getByRole("button", { name: "Sync now" }).click();
      await expect(
        page.getByRole("alert").filter({ hasText: "Connect the company's AliExpress account first." }),
      ).toBeVisible({ timeout: 2_000 });
    }).toPass({ timeout: 20_000 });

    // The shop's page says so and leads to the company's, where an owner
    // connects the account again; the owners are mailed the same.
    await page.goto(`/t/${slug}/aliexpress`);
    await expect(page.locator("[data-aliexpress]")).toHaveAttribute("data-aliexpress", "lapsed");
    await expect(page.getByLabel("AliExpress product")).toHaveCount(0);
    await page.getByRole("link", { name: "Connect it again on the company's page" }).click();
    await expect(page.locator("[data-company-aliexpress]")).toHaveAttribute("data-company-aliexpress", "lapsed");
    await expect(page.locator("[data-company-aliexpress]")).toContainText("Access refused");
    const mail = await mailTo(request, owner, "Connect the AliExpress account of");
    expect(unescapeSlashes(mail.html)).toContain(new URL(page.url()).pathname);

    await page.getByRole("button", { name: "Connect again" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress account connected.");
    await expect(page.locator("[data-company-aliexpress]")).toHaveAttribute("data-company-aliexpress", "connected");
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await aliexpress.stop();
  }
});

test("an access AliExpress soon stops renewing says so, and its owners are mailed ahead", async ({ page, request }) => {
  const aliexpress = new FakeAliexpress();
  // Renewed for an hour more, no further.
  aliexpress.connectionRefreshLifetime = 3_600;
  await aliexpress.start();
  try {
    const owner = uniqueEmail("merchant");
    await registerWithEmail(page, owner);
    const { name, slug } = uniqueTenant("Ali Ending Shop");
    await createTenant(page, name);
    const company = await setLegalIdentity(page, slug);
    await page.goto(company.companyUrl);
    await page.getByRole("button", { name: "Connect the AliExpress account" }).click();
    const account = page.locator("[data-company-aliexpress]");
    await expect(account).toHaveAttribute("data-company-aliexpress", "ending");
    await expect(account.locator("[data-aliexpress-renewable-until]")).toBeVisible();
    await expect(account.getByRole("alert")).toContainText("Connect the account again before then");
    const mail = await mailTo(request, owner, "The AliExpress connection of");
    expect(unescapeSlashes(mail.html)).toContain(new URL(page.url()).pathname);

    // Connected again, for two days: nothing to warn of.
    aliexpress.connectionRefreshLifetime = undefined;
    await page.getByRole("button", { name: "Connect again" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress account connected.");
    await expect(account).toHaveAttribute("data-company-aliexpress", "connected");
    await expect(account.getByRole("alert")).toHaveCount(0);
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await aliexpress.stop();
  }
});

// Order forwarding: the shop's paid orders are bought on AliExpress for the
// shopper, delivered free by AliExpress itself, and fulfilled with the parcel
// number once it ships. The storefront runs on a port of its own.
const app = new StorefrontApp(Number(process.env.E2E_ALIEXPRESS_SHOP_PORT ?? 3458));

/// Who buys: an address of the test's own, as the mails to it are counted
/// while the other workers' shoppers buy too.
let shopper = "";

test.beforeEach(() => {
  shopper = uniqueEmail("ada");
});
test.afterEach(() => app.stop());

/// A shopper fills the storefront's checkout for `quantity` roses,
/// stopping short of paying.
async function fillCheckout(page: Page, quantity: number) {
  await page.goto(`${app.url}/p/cat-tunnel-deluxe`);
  await page.getByLabel("Colour").selectOption("Rose");
  await page.getByLabel("Quantité").fill(String(quantity));
  await page.getByRole("button", { name: "Ajouter au panier" }).click();
  await expect(page.locator("[data-cart-drawer].open .drawer-panel")).toBeVisible();
  // Whichever node prices the cart, a moment after the product was
  // published, offers the checkout at once (#558).
  await page.goto(`${app.url}/cart`);
  await page.getByRole("link", { name: "Commander" }).click();
  await page.getByLabel("E-mail", { exact: true }).fill(shopper);
  await page.getByLabel("Nom complet").fill("Ada Lovelace");
  await page.getByLabel("Adresse", { exact: true }).fill("1 rue de la Paix");
  await page.getByLabel("Pays", { exact: true }).selectOption("FR");
  await page.getByLabel("Code postal", { exact: true }).fill("75002");
  await page.getByLabel("Code postal", { exact: true }).blur();
  // The city is picked from AliExpress's list, as in every shop.
  await expect(page.getByLabel("Département")).toHaveValue("Paris");
  // A form filled from the last order keeps the département while the
  // country's lists are on their way again, and "Ville" labels the typed
  // city until they are back: asked for by its role, the list is waited for
  // rather than the text box picked from (#503).
  await page.getByRole("combobox", { name: "Ville", exact: true }).selectOption("PARIS 2E ARRONDISSEMENT");
  await page.getByLabel("Téléphone").fill("06 12 34 56 78");
}

/// A shopper buys `quantity` roses on the storefront and pays: the
/// order's id.
async function buyRoses(
  page: Page,
  request: APIRequestContext,
  stripe: FakeStripe,
  webhookUrl: string,
  quantity: number,
  address?: () => Promise<void>,
  // Paid with a method that cannot hold money (iDEAL): taken as they pay.
  taken = false,
) {
  await fillCheckout(page, quantity);
  await address?.();
  await page.getByRole("button", { name: /^Payer ma commande/ }).click();
  await expect(page).toHaveURL(/\/checkout\/complete\?.*redirect_status=succeeded/, { timeout: 30_000 });
  const intent = stripe.lastIntent()!;
  stripe.pay(intent.id);
  if (taken) intent.captured = true;
  const body = JSON.stringify({
    id: `evt_${intent.id}`,
    type: taken ? "payment_intent.succeeded" : "payment_intent.amount_capturable_updated",
    data: { object: { id: intent.id, object: "payment_intent" } },
  });
  const paid = await request.post(webhookUrl, {
    data: body,
    headers: { "content-type": "application/json", "stripe-signature": stripeSignature(body, "whsec_e2e") },
  });
  expect(paid.status()).toBe(204);
  // The return page looks again on its own; only sent there when the
  // browser left it (see shop.ts), not when it already went on to the order.
  if (!page.url().includes("/checkout/complete") && !/\/orders\/[0-9a-f]{64}$/.test(page.url())) {
    await page.goto(`${app.url}/checkout/complete?redirect_status=succeeded`);
  }
  await expect(page).toHaveURL(new RegExp(`${app.url}/orders/[0-9a-f]{64}$`), { timeout: 15_000 });
  return page.url().split("/").at(-1)!;
}

/// Opens the order's page and waits until its AliExpress card says `status`.
async function forwardIs(page: Page, url: string, status: string) {
  await page.goto(url);
  await expect(page.locator("[data-order-aliexpress]")).toHaveAttribute("data-order-aliexpress", status, {
    timeout: 20_000,
  });
}

test("a shopper picks AliExpress's province and the order goes in its words", async ({ page, request }) => {
  test.setTimeout(150_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    const webhookUrl = (await page.locator("[data-webhook-url]").textContent())?.trim() ?? "";
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    const url = `/t/${slug}/orders/${await buyRoses(page, request, stripe, webhookUrl, 1, async () => {
      const province = page.getByLabel("Région / Province");
      const city = page.getByLabel("Ville", { exact: true });
      const town = page.getByLabel("Commune", { exact: true });
      const hint = page.locator("[data-commune-hint]");
      // France's list has towns, and an "Other" where one can be typed.
      await expect(hint).toBeHidden();
      await city.selectOption("Other");
      await expect(page.getByLabel("Votre ville")).toBeVisible();
      // Belgium's list holds provinces, so its town goes with the street.
      await page.getByLabel("Pays", { exact: true }).selectOption("BE");
      await page.getByLabel("Code postal", { exact: true }).fill("6000");
      await page.getByLabel("Code postal", { exact: true }).blur();
      await expect(province).toHaveValue("Region Wallonne");
      await expect(page.getByLabel("Province / district").locator("option[value=Hainaut]")).toHaveCount(1);
      await expect(hint).toBeVisible();
      // Sweden has no list: its city is typed and no province is asked for.
      await page.getByLabel("Pays", { exact: true }).selectOption("SE");
      await expect(province).toBeHidden();
      await expect(page.getByRole("textbox", { name: "Ville", exact: true })).toBeVisible();
      // The postal code picks the province, then a city with towns has them
      // picked from, and nothing is typed.
      await page.getByLabel("Pays", { exact: true }).selectOption("IT");
      await expect(hint).toBeHidden();
      await page.getByLabel("Code postal", { exact: true }).fill("95021");
      await page.getByLabel("Code postal", { exact: true }).blur();
      await expect(province).toHaveValue("Sicilia");
      await expect(city.locator("option[value=Catania]")).toHaveCount(1);
      await expect(town).toBeHidden();
      await city.selectOption("Catania");
      await expect(page.getByLabel("Votre ville")).toHaveCount(0);
      await expect(page.getByRole("textbox", { name: "Ville" })).toHaveCount(0);
      await expect(town.locator("option[value='Aci Castello']")).toHaveCount(1);
      // A code naming no region leaves it to the shopper.
      await page.getByLabel("Code postal", { exact: true }).fill("99000");
      await page.getByLabel("Code postal", { exact: true }).blur();
      await expect(province).toBeVisible();
      await province.selectOption("Lazio");
      await expect(city.locator("option[value=Roma]")).toHaveCount(1);
      await city.selectOption("Roma");
      await town.selectOption("Albano Laziale");
    })}`;
    // The merchant's page reads the read model, a moment behind the payment.
    await page.goto(url);
    await expect(page.getByRole("button", { name: "Place on AliExpress" })).toBeVisible({ timeout: 15_000 });
    await page.getByRole("button", { name: "Place on AliExpress" }).click();
    await forwardIs(page, url, "placed");
    // In AliExpress's words, the shopper's pick, with their town kept for the
    // courier.
    expect(aliexpress.orders[0].address).toMatchObject({
      province: "Lazio",
      city: "Roma",
      address2: "Albano Laziale",
      zip: "99000",
      country: "IT",
    });
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("a shopper cancels their order until the shop places it on AliExpress", async ({ page, request }) => {
  test.setTimeout(150_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    const webhookUrl = (await page.locator("[data-webhook-url]").textContent())?.trim() ?? "";
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    // Saved, the money held: the shopper cancels it, nothing is charged.
    const first = await buyRoses(page, request, stripe, webhookUrl, 1);
    const firstIntent = stripe.lastIntent()!;
    const firstReference = (await page.locator("[data-order-reference]").textContent()) ?? "";
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "authorized");
    const cancelMails = await mailCountOf(request, shopper, "Cancelled: your ");
    await page.getByText("Annuler ma commande").click();
    await page.getByRole("button", { name: "Confirmer l'annulation" }).click();
    await expect(page.locator("[data-order-cancel-notice]")).toHaveText(
      "Votre commande est annulée : rien n'a été débité.",
    );
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "cancelled");
    await expect(page.locator("[data-order-cancel]")).toHaveCount(0);
    expect(firstIntent.cancelled).toBe(true);
    expect(firstIntent.captured).toBe(false);
    expect(stripe.refunds).toEqual([]);
    // And is mailed so: the hold goes back, nothing to refund.
    const cancelled = await mailTo(request, shopper, "Cancelled: your ", cancelMails);
    expect(cancelled.subject).toContain(firstReference);
    expect(cancelled.html).toContain("Nothing was charged");
    // The merchant sees it cancelled, its hold given back; it is not placed.
    // The page reads the read model, a moment behind the shopper's cancel.
    await page.goto(`/t/${slug}/orders/${first}`);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "cancelled", {
      timeout: 15_000,
    });
    await expect(page.locator("[data-order-payment]")).toHaveAttribute("data-order-payment", "released", {
      timeout: 15_000,
    });
    await expect(page.locator('[data-order-mail="order_cancelled"]')).toHaveAttribute("data-mailed", "mailed", {
      timeout: 15_000,
    });
    await expect(page.getByRole("button", { name: "Place on AliExpress" })).toHaveCount(0);
    expect(aliexpress.orders).toHaveLength(0);

    // Paid with a method that cannot hold money: taken at checkout, the
    // order paid from the start. The shopper cancels it all the same, and
    // is told the money comes back, not that nothing was charged (#1088).
    await buyRoses(page, request, stripe, webhookUrl, 1, undefined, true);
    const takenIntent = stripe.lastIntent()!;
    const takenReference = (await page.locator("[data-order-reference]").textContent()) ?? "";
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid");
    const refundMails = await mailCountOf(request, shopper, "Cancelled: your ");
    await page.getByText("Annuler ma commande").click();
    await expect(page.locator("[data-order-cancel]")).toContainText(
      "votre paiement vous est remboursé en totalité, sous 5 à 10 jours ouvrés selon votre banque",
    );
    await page.getByRole("button", { name: "Confirmer l'annulation" }).click();
    await expect(page.locator("[data-order-cancel-notice]")).toHaveText(
      "Votre commande est annulée : votre paiement vous est remboursé en totalité. L'argent revient sur votre compte sous 5 à 10 jours ouvrés, selon votre banque.",
    );
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "cancelled");
    await expect(page.locator("[data-order-cancel]")).toHaveCount(0);
    expect(takenIntent.cancelled).toBe(false);
    expect(stripe.refunds).toEqual([{ payment_intent: takenIntent.id, amount: takenIntent.amount }]);
    const refunded = await mailTo(request, shopper, "Cancelled: your ", refundMails);
    expect(refunded.subject).toContain(takenReference);
    expect(refunded.html).toContain("The money you paid is on its way back");
    expect(aliexpress.orders).toHaveLength(0);
    stripe.refunds.length = 0;

    // Placed on AliExpress by the merchant: too late to cancel, and paid.
    const second = await buyRoses(page, request, stripe, webhookUrl, 1);
    const secondShopOrder = page.url();
    const secondReference = (await page.locator("[data-order-reference]").textContent()) ?? "";
    await expect(page.locator("[data-order-cancel]")).toBeVisible();
    const paidMails = await mailCountOf(request, shopper, "Payment received for your ");
    // Stopped while its money is held: no new payment, the keys kept until
    // the merchant forgets them. Saving them again takes payments again.
    await page.goto(`/t/${slug}/orders`);
    await expect(page.locator(`[data-order="${secondReference.trim()}"]`)).toBeVisible({ timeout: 15_000 });
    await page.goto(`/t/${slug}/payments`);
    await page.getByRole("button", { name: "Stop taking payments" }).click();
    await expect(page.getByRole("status")).toContainText("Payments stopped.");
    await expect(page.locator("[data-payments-stopped]")).toBeVisible();
    await expect(page.locator("[data-payments-forgetting]")).toContainText("The keys stay until you forget them");
    await expect(page.locator("[data-payments-forgetting]")).toContainText("still held or owed");
    await expect(page.getByRole("button", { name: "Forget the keys" })).toBeVisible();
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await expect(page.locator("[data-payments-stopped]")).toHaveCount(0);
    // The merchant's page reads the read model, a moment behind the payment.
    await page.goto(`/t/${slug}/orders/${second}`);
    await expect(page.getByRole("button", { name: "Place on AliExpress" })).toBeVisible({ timeout: 15_000 });
    await page.getByRole("button", { name: "Place on AliExpress" }).click();
    await forwardIs(page, `/t/${slug}/orders/${second}`, "placed");
    await page.goto(secondShopOrder);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid", { timeout: 15_000 });
    await expect(page.locator("[data-order-cancel]")).toHaveCount(0);
    // The money taken, the shopper is mailed with the invoice's link.
    const receipt = await mailTo(request, shopper, "Payment received for your ", paidMails);
    expect(receipt.subject).toContain(secondReference);
    await page.goto(`/t/${slug}/orders/${second}`);
    await expect(page.locator('[data-order-mail="order_paid"]')).toHaveAttribute("data-mailed", "mailed", {
      timeout: 15_000,
    });
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("a shopper is offered another product for goods AliExpress no longer has", async ({ page, request }) => {
  test.setTimeout(180_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  // The other colour is in stock, and cheaper than the rose one.
  aliexpress.sku("12000037002").price = "3.00";
  aliexpress.sku("12000037002").stock = 40;
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    const webhookUrl = (await page.locator("[data-webhook-url]").textContent())?.trim() ?? "";
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    // A rose tunnel at 8.62 €, its money held.
    const order = await buyRoses(page, request, stripe, webhookUrl, 1);
    const shopOrder = page.url();
    const intent = stripe.lastIntent()!;
    const reference = ((await page.locator("[data-order-reference]").textContent()) ?? "").trim();
    await expect(page.locator("[data-order-total]")).toContainText("8,62");
    await expect(page.locator("[data-order-replacement]")).toHaveCount(0);

    // AliExpress runs out of it before the merchant places the order: the
    // order is told which of its goods are missing, and its page proposes
    // the other colour in their place.
    aliexpress.sku("12000037001").stock = 0;
    await page.goto(`/t/${slug}/orders/${order}`);
    await expect(page.getByRole("button", { name: "Place on AliExpress" })).toBeVisible({ timeout: 15_000 });
    await page.getByRole("button", { name: "Place on AliExpress" }).click();
    await forwardIs(page, `/t/${slug}/orders/${order}`, "failed");
    const card = page.locator("[data-order-replacements]");
    await expect(card.locator("[data-replacement-missing]")).toHaveAttribute(
      "data-replacement-missing",
      "Cat Tunnel Deluxe · Rose × 1",
    );
    await expect(card.locator("[data-replacement-reason]")).toContainText("the order needs 1");
    await expect(card.getByLabel("First choice").locator("option:checked")).toContainText(
      "Cat Tunnel Deluxe · Blue, 6.00 € (2.62 € less each)",
    );
    await expect(card.getByLabel("Second choice")).toHaveValue("");
    expect(aliexpress.orders).toHaveLength(0);

    // Offered: the shopper is mailed what they may have instead, and until
    // when they choose.
    const offers = await mailCountOf(request, shopper, "Your choice is needed: your ");
    await card.getByRole("button", { name: "Offer to the shopper" }).click();
    await expect(page.getByRole("status")).toContainText("Offered to the shopper.");
    await expect(card.locator("[data-replacement-offered]")).toBeVisible();
    await expect(card.locator("[data-replacement-choice]")).toContainText("Cat Tunnel Deluxe · Blue");
    const offer = await mailTo(request, shopper, "Your choice is needed: your ", offers);
    expect(offer.subject).toContain(reference);
    expect(offer.html).toContain("Cat Tunnel Deluxe · Rose");
    expect(offer.html).toContain("Cat Tunnel Deluxe · Blue");
    expect(offer.html).toContain("€2.62 less on your order");
    await expect(async () => {
      await page.reload();
      await expect(card.locator("[data-replacement-mail]")).toHaveAttribute("data-replacement-mail", "sent");
    }).toPass({ timeout: 20_000 });
    // While they choose, nothing is placed and nothing taken.
    await page.getByRole("button", { name: "Take the payment" }).click();
    await expect(page.getByRole("alert")).toContainText("The shopper is choosing a replacement");
    expect(intent.captured).toBe(false);

    // The shopper takes the other colour on their order's page: the order
    // holds it, and is worth what it costs.
    await page.goto(shopOrder);
    const offered = page.locator("[data-order-replacement]");
    await expect(offered).toContainText("Cat Tunnel Deluxe · Rose");
    await expect(offered.locator("[data-replacement-choice]")).toContainText("Cat Tunnel Deluxe · Blue");
    await offered.getByRole("button", { name: "Envoyez-moi celui-ci" }).click();
    await expect(page.locator("[data-order-replacement-notice]")).toHaveText(
      "Merci : votre commande contient maintenant ce que vous avez choisi.",
    );
    await expect(page.locator("[data-order-replacement]")).toHaveCount(0);
    await expect(page.locator("[data-order-replaced]")).toHaveAttribute("data-order-replaced", "accepted");
    await expect(page.locator("[data-order]")).toContainText("Cat Tunnel Deluxe · Blue");
    await expect(page.locator("[data-order-total]")).toContainText("6,00");

    // The merchant places it: the other colour is bought, and the card is
    // asked for 6.00 € of the 8.62 € it held, the rest never charged.
    await page.goto(`/t/${slug}/orders/${order}`);
    await expect(page.locator('[data-replacement-answer="accepted"]')).toBeVisible({ timeout: 15_000 });
    await page.getByRole("button", { name: "Place again" }).click();
    await forwardIs(page, `/t/${slug}/orders/${order}`, "placed");
    expect(aliexpress.orders).toHaveLength(1);
    await expect(page.locator("[data-order-payment]")).toHaveAttribute("data-order-payment", "paid", {
      timeout: 15_000,
    });
    expect(intent.captured).toBe(true);
    expect(intent.taken).toBe(600);
    expect(stripe.refunds).toEqual([]);
    await expect(page.locator("[data-order-line]")).toHaveAttribute("data-order-line", "Cat Tunnel Deluxe");
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("an order AliExpress may have stays out of the shopper's hands", async ({ page, request }) => {
  test.setTimeout(150_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    const webhookUrl = (await page.locator("[data-webhook-url]").textContent())?.trim() ?? "";
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    const order = await buyRoses(page, request, stripe, webhookUrl, 1);
    const shopperOrder = page.url();
    const merchantOrder = `/t/${slug}/orders/${order}`;
    await expect(page.locator("[data-order-cancel]")).toBeVisible();

    // AliExpress takes the order but its answer carries no number: it may
    // have it, and the shopper can no longer cancel.
    aliexpress.placeAnswers.push("lost", "refused");
    // The merchant's page reads the read model, a moment behind the payment;
    // the order is there at once all the same (#838).
    expect((await page.goto(merchantOrder))?.status()).toBe(200);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "authorized", {
      timeout: 15_000,
    });
    // Nothing asked of AliExpress yet: the hold is not at risk.
    await expect(page.locator("[data-order-hold-at-risk]")).toHaveCount(0);
    await page.getByRole("button", { name: "Place on AliExpress" }).click();
    await forwardIs(page, merchantOrder, "failed");
    await expect(page.locator("[data-order-aliexpress-error]")).toContainText(
      "look at the account's orders on AliExpress before placing this one again",
    );
    // The money is still only held while AliExpress may have the order: the
    // merchant is told to take it before the hold lapses. The order's own
    // row says so, a moment behind the forwarding's.
    await page.goto(merchantOrder);
    await expect(page.locator("[data-order-hold-at-risk]")).toContainText(
      "Check AliExpress and take the payment before",
      { timeout: 15_000 },
    );
    await expect(page.locator("[data-order-hold-reminded]")).toHaveCount(0);
    // AliExpress's list may not show it yet: the merchant is asked to rule
    // it out only half an hour later.
    await expect(page.locator("[data-order-aliexpress-rule-out-soon]")).toBeVisible();
    await expect(page.locator("[data-order-aliexpress-rule-out]")).toHaveCount(0);

    // Placed again, AliExpress refuses outright: the first may be there all
    // the same, so the shopper still cannot cancel.
    await page.getByRole("button", { name: "Place again" }).click();
    await page.goto(merchantOrder);
    await expect(page.locator("[data-order-aliexpress-error]")).toContainText("AliExpress refused the order", {
      timeout: 20_000,
    });
    await page.goto(shopperOrder);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "authorized");
    await expect(page.locator("[data-order-cancel]")).toHaveCount(0);
    await page.goto(merchantOrder);
    await expect(page.locator("[data-order-aliexpress-rule-out-soon]")).toBeVisible();
    expect(aliexpress.orders).toHaveLength(1);
    await expect(page.locator("[data-order-settle-outside]")).toHaveCount(0);

    // Nobody acted, and Stripe dropped the hold: the order is kept open,
    // nothing taken, since AliExpress may be shipping it. The shop paid
    // AliExpress, so the merchant collects from the shopper another way and
    // says so: the order is paid, and invoiced as settled outside timada.
    const intent = stripe.lastIntent()!;
    stripe.intents.get(intent.id)!.cancelled = true;
    const dropped = JSON.stringify({
      id: `evt_${intent.id}_canceled`,
      type: "payment_intent.canceled",
      data: { object: { id: intent.id, object: "payment_intent" } },
    });
    const told = await request.post(webhookUrl, {
      data: dropped,
      headers: { "content-type": "application/json", "stripe-signature": stripeSignature(dropped, "whsec_e2e") },
    });
    expect(told.status()).toBe(204);
    await page.goto(merchantOrder);
    await expect(page.locator("[data-order-payment]")).toHaveAttribute("data-order-payment", "released", {
      timeout: 15_000,
    });
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "authorized");
    await expect(page.locator("[data-order-hold-at-risk]")).toHaveCount(0);
    await page.getByLabel("How it was paid (optional)").fill("Bank transfer received");
    await page.getByRole("button", { name: "Settled outside timada" }).click();
    await expect(page.getByRole("status")).toContainText("settled outside timada");
    await expect(page.locator("[data-order-payment]")).toHaveAttribute("data-order-payment", "settled_outside", {
      timeout: 15_000,
    });
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid");
    await expect(page.locator("[data-order-settled-outside]")).toContainText("Bank transfer received");
    await expect(page.locator("[data-order-settle-outside]")).toHaveCount(0);
    // The invoice follows, with the payment shown as settled outside.
    await page.goto(merchantOrder);
    await expect(page.locator("[data-order-documents] [data-document]")).toHaveCount(1, { timeout: 20_000 });
    await expect(page.locator("[data-order-documents] [data-document]")).toContainText("invoice");
    // No "payment taken" mail: nothing was taken from the card.
    await expect(page.locator("[data-order-mail='order_paid']")).toHaveCount(0);
    await page.goto(shopperOrder);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid");
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("a shop places its paid orders on AliExpress and fulfils them with the tracking", async ({
  page,
  request,
  browser,
}) => {
  test.setTimeout(240_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  // The other colour is in stock, and cheaper than the rose one: what a
  // shopper is offered when AliExpress closes an order for the rose.
  aliexpress.sku("12000037002").price = "3.00";
  aliexpress.sku("12000037002").stock = 40;
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    const webhookUrl = (await page.locator("[data-webhook-url]").textContent())?.trim() ?? "";
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    // By hand first: only the seller delivers, untracked, so the order is not placed
    // and says why, with what was offered.
    await page.goto(`/t/${slug}/aliexpress?tab=orders`);
    await expect(page.locator("[data-aliexpress-forwarding]")).toHaveAttribute("data-aliexpress-forwarding", "manual");
    aliexpress.freight = [{ service_name: "YANWEN_JYT", cents: 120, tracking: false }];
    const first = `/t/${slug}/orders/${await buyRoses(page, request, stripe, webhookUrl, 1)}`;
    // The merchant's page reads the read model, a moment behind the payment.
    await page.goto(first);
    await expect(page.locator("[data-order-aliexpress]")).toHaveAttribute("data-order-aliexpress", "none", {
      timeout: 15_000,
    });
    await page.getByRole("button", { name: "Place on AliExpress" }).click();
    await expect(page.getByRole("status")).toContainText("The order is being placed on AliExpress.");
    await forwardIs(page, first, "failed");
    await expect(page.locator("[data-order-aliexpress-error]")).toContainText(
      "No delivery of “Cat Tunnel Deluxe” to FR on AliExpress can be followed; offered: YANWEN_JYT (1.20 EUR, 7–12 days).",
    );
    expect(aliexpress.orders).toHaveLength(0);

    // The merchant buys it on AliExpress's own site instead and says so
    // (#1249): the order has its supplier's order, and nothing places it
    // from here, which would buy it twice. Said by mistake, it is taken
    // back, and the order is to place again.
    const aliexpressCard = page.locator("[data-order-aliexpress]");
    const byHand = aliexpressCard.locator("[data-order-aliexpress-say-by-hand]");
    const noted = page.getByRole("status").filter({ hasText: "Noted" });
    await byHand.getByLabel("AliExpress order number (optional)").fill("8201234567890123");
    await byHand.getByLabel("Note (optional)").fill("No tracked delivery from here.");
    await byHand.getByRole("button", { name: "Bought on AliExpress by hand" }).click();
    await expect(noted).toContainText("the goods were bought on AliExpress by hand");
    await expect(aliexpressCard).toHaveAttribute("data-order-aliexpress", "by_hand");
    await expect(aliexpressCard.locator("[data-order-aliexpress-summary]")).toContainText("Bought on AliExpress by hand");
    await expect(aliexpressCard.locator("[data-order-aliexpress-by-hand]")).toHaveAttribute(
      "data-order-aliexpress-by-hand",
      "8201234567890123",
    );
    await expect(aliexpressCard.locator("[data-order-aliexpress-by-hand-note]")).toHaveText("No tracked delivery from here.");
    await expect(aliexpressCard.locator("[data-order-aliexpress-error]")).toHaveCount(0);
    await expect(aliexpressCard.getByRole("button", { name: /^Place/ })).toHaveCount(0);
    await expect(byHand).toHaveCount(0);
    await aliexpressCard.getByRole("button", { name: "Not bought by hand after all" }).click();
    await expect(noted).toContainText("the goods were not bought by hand");
    await expect(aliexpressCard).toHaveAttribute("data-order-aliexpress", "failed");
    await expect(byHand).toHaveCount(1);
    expect(aliexpress.orders).toHaveLength(0);

    // Shipped by AliExpress again: placed, for the merchant to pay in
    // AliExpress.
    aliexpress.freight = [
      { service_name: "CAINIAO_PREMIUM", cents: 990, tracking: true },
      { service_name: "CAINIAO_STANDARD", cents: 0, tracking: true },
    ];
    await page.getByRole("button", { name: "Place again" }).click();
    await forwardIs(page, first, "placed");
    expect(aliexpress.orders).toHaveLength(1);
    const manual = aliexpress.orders[0];
    expect(manual.tryToPay).toBe(false);
    expect(manual.items).toEqual([
      {
        product_id: Number(PRODUCT_ID),
        sku_attr: aliexpress.skuAttr(aliexpress.sku("12000037001")),
        product_count: 1,
        logistics_service_name: "CAINIAO_STANDARD",
        order_memo: expect.any(String),
      },
    ]);
    expect(manual.address).toMatchObject({
      full_name: "Ada Lovelace",
      address: "1 rue de la Paix",
      zip: "75002",
      city: "PARIS 2E ARRONDISSEMENT",
      province: "Paris",
      country: "FR",
      phone_country: "+33",
      mobile_no: "612345678",
    });
    await expect(page.locator(`[data-order-aliexpress-order="${manual.id}"]`)).toBeVisible();
    await expect(page.locator("[data-order-aliexpress]")).toContainText("Pay it in AliExpress.");
    await expect(page.getByRole("button", { name: "Place again" })).toHaveCount(0);

    // Then as they come, paid by AliExpress: the order is placed on its
    // own, and once its parcel ships the order is fulfilled with it.
    await page.goto(`/t/${slug}/aliexpress?tab=orders`);
    await page.getByLabel("Place paid orders on AliExpress automatically").check();
    await page.getByLabel("Ask AliExpress to pay them with the account's saved payment method").check();
    await page.getByLabel("Phone for orders whose shopper gave none").fill("01 89 76 02 12");
    await page.getByRole("button", { name: "Save orders settings" }).click();
    await expect(page.getByRole("status")).toContainText("Orders settings saved.");
    await expect(page.getByLabel("Phone for orders whose shopper gave none")).toHaveValue("01 89 76 02 12");
    await expect(page.locator("[data-aliexpress-forwarding]")).toHaveAttribute("data-aliexpress-forwarding", "auto");
    // The merchant says where the shop lives, so its mails link to it.
    await page.goto(`/t/${slug}/api-keys`);
    await page.getByLabel("Where shoppers find the shop").fill(app.url);
    await page.getByRole("button", { name: "Save address" }).click();
    await expect(page.getByRole("status")).toContainText("Storefront address saved.");
    // By a shopper whose browser reads French: their parcel's steps will be
    // asked for in it.
    await page.setExtraHTTPHeaders({ "accept-language": "fr-FR" });
    const second = `/t/${slug}/orders/${await buyRoses(page, request, stripe, webhookUrl, 2)}`;
    await page.setExtraHTTPHeaders({});
    await forwardIs(page, second, "placed");
    const auto = aliexpress.orders[1];
    expect(auto.tryToPay).toBe(true);
    expect(auto.items[0].product_count).toBe(2);
    // Placed on AliExpress: the shopper's money is taken, and invoiced.
    await page.goto(second);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid", { timeout: 15_000 });
    expect(stripe.lastIntent()!.captured).toBe(true);

    // AliExpress pushes the order's new status to the platform's webhook
    // (its message push, signed with the app's key and secret): the order
    // is read again at once, without waiting for the sweep. A push that
    // does not check out, or is not a push, is refused; another topic, or
    // an order no shop placed, is taken and let go.
    const pushUrl = "/aliexpress/webhook";
    aliexpress.ship(auto.id, "LP00123456FR");
    const readsBefore = aliexpress.orderReads();
    const pushed = await aliexpress.push(request, pushUrl, auto.id, "OrderShipped");
    expect(pushed.status()).toBe(200);
    await expect.poll(() => aliexpress.orderReads(), { timeout: 5_000 }).toBeGreaterThan(readsBefore);
    await forwardIs(page, second, "done");
    const forged = await aliexpress.push(request, pushUrl, auto.id, "OrderShipped", { signature: "0".repeat(64) });
    expect(forged.status()).toBe(401);
    const unknown = await aliexpress.push(request, pushUrl, "8199999999999999", "OrderShipped");
    expect(unknown.status()).toBe(200);
    const otherTopic = await aliexpress.push(request, pushUrl, auto.id, "", {
      body: JSON.stringify({ seller_id: "1234", message_type: 1, data: { trade_order_id: auto.id }, timestamp: 1, site: "ae_global" }),
    });
    expect(otherTopic.status()).toBe(200);
    // (Valid JSON: Playwright re-encodes any other string before sending.)
    const malformed = await aliexpress.push(request, pushUrl, auto.id, "", { body: JSON.stringify({ hello: "world" }) });
    expect(malformed.status()).toBe(400);
    // The order is fulfilled before its forward is closed, but the page reads
    // each from its own read model, and either may be the one behind.
    await page.goto(second);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "fulfilled", {
      timeout: 15_000,
    });
    await expect(page.locator("[data-order-aliexpress-tracking]")).toHaveText("LP00123456FR", { timeout: 15_000 });
    await expect(page.locator("[data-order-tracking]")).toHaveText("LP00123456FR");
    // No carrier page: Cainiao's would name the supplier.
    await expect(page.locator("[data-order-tracking] a")).toHaveCount(0);
    // The shopper is mailed the shipment (the page reads the read model, a moment behind).
    await expect(page.locator('[data-order-mail="order_shipped"]')).toHaveAttribute("data-mailed", "mailed", {
      timeout: 15_000,
    });
    // The sweep asks AliExpress where the parcel is, and the shopper's order
    // page tells how far it is and lists its steps, latest first, in the
    // language the shopper ordered in: asked for in English, which the
    // status is read from, then in French.
    const secondId = second.split("/").at(-1)!;
    await expect(async () => {
      await page.goto(`${app.url}/orders/${secondId}`);
      await expect(page.locator('[data-order-parcel="LP00123456FR"]')).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 15_000 });
    const parcel = page.locator('[data-order-parcel="LP00123456FR"]');
    await expect(parcel).toHaveAttribute("data-parcel-status", "in_transit");
    await expect(parcel.locator(".parcel-status strong")).toHaveText("En route");
    await expect(parcel.locator("[data-parcel-expected]")).toHaveText("Arrivée prévue le 21 novembre 2026");
    // Two of the four legs of its journey are behind it.
    await expect(parcel.locator(".parcel-progress")).toHaveAttribute("data-parcel-progress", "2");
    await expect(parcel.locator(".parcel-progress li[data-leg-done]")).toHaveCount(2);
    await expect(parcel.locator('.parcel-progress li[aria-current="step"]')).toHaveText("En route");
    const steps = parcel.locator(".parcel-steps li");
    await expect(steps).toHaveCount(2);
    await expect(steps.first()).toContainText("Départ du pays d'origine");
    await expect(steps.first().locator("time")).toHaveText("9 novembre 2026");
    await expect(steps.last()).toContainText("Colis pris en charge par le transporteur");
    // Nothing tells where the goods come from: no carrier, no English.
    await expect(parcel).not.toContainText("YunExpress");
    await expect(parcel).not.toContainText("Departed");
    expect(aliexpress.parcelLanguages.slice(0, 2)).toEqual(["en_US", "fr_FR"]);
    // The shipping mail links to the page that says where the parcel is. It
    // opens in a browser the shop has never seen, on the link alone, and
    // tells nothing of who ordered or where the parcel goes.
    const shippedMail = await mailTo(request, shopper, "Shipped: your ");
    const tracking = unescapeSlashes(shippedMail.html).match(
      /href="([^"]+\/orders\/[0-9a-f]{64}\/tracking\?key=[\w-]{43})"/,
    )?.[1];
    expect(tracking, "the shipping mail links to the parcel's page").toBeTruthy();
    expect(tracking).toContain(`${app.url}/orders/${secondId}/tracking`);
    const stranger = await browser.newContext({ ignoreHTTPSErrors: true });
    const followed = await stranger.newPage();
    await followed.goto(tracking!);
    await expect(followed.locator("[data-tracking]")).toHaveAttribute("data-tracking", "fulfilled");
    const followedParcel = followed.locator('[data-order-parcel="LP00123456FR"]');
    await expect(followedParcel).toHaveAttribute("data-parcel-status", "in_transit");
    await expect(followedParcel.locator(".parcel-progress")).toHaveAttribute("data-parcel-progress", "2");
    await expect(followedParcel.locator(".parcel-steps li")).toHaveCount(2);
    await expect(followed.locator("[data-tracking-expected]")).toContainText("Livraison prévue entre le ");
    await expect(followed.locator("[data-tracking-late]")).toHaveCount(0);
    await expect(followed.locator("main")).not.toContainText("rue de la Paix");
    await expect(followed.locator("main")).not.toContainText(shopper);
    await expect(followed.locator("main")).not.toContainText("YunExpress");
    // The order's own page still asks who reads it, and a link whose key is
    // not the order's opens nothing.
    await followed.locator("[data-tracking-order]").click();
    await expect(followed).toHaveURL(/\/account\/sign-in/);
    expect((await followed.goto(`${tracking!.slice(0, -1)}${tracking!.endsWith("A") ? "B" : "A"}`))!.status()).toBe(404);
    expect((await followed.goto(`${app.url}/orders/${secondId}/tracking`))!.status()).toBe(404);
    // On its way, the parcel's news is mailed to its shopper too, at most
    // once a day: its latest steps, the newest first, and the same link.
    const updateMail = await mailTo(request, shopper, "On its way: your ");
    const updateHtml = unescapeSlashes(updateMail.html);
    expect(updateHtml).toContain("LP00123456FR");
    expect(updateHtml).toContain("9 November 2026: Departed from origin country");
    expect(updateHtml.indexOf("Departed from origin country")).toBeLessThan(
      updateHtml.indexOf("Shipment accepted by carrier"),
    );
    expect(updateHtml).toContain(`href="${tracking}"`);
    // The merchant's order page lists the same steps in the carrier's
    // English, with who carries the parcel.
    await page.goto(second);
    const merchantParcel = page.locator('[data-order-parcel="LP00123456FR"]');
    await expect(merchantParcel).toHaveAttribute("data-parcel-status", "in_transit");
    await expect(merchantParcel).toContainText("On its way.");
    await expect(merchantParcel).toContainText("Carried by YunExpress.");
    await expect(merchantParcel).toContainText("Expected 2026-11-21.");
    const merchantSteps = merchantParcel.locator("ol li");
    await expect(merchantSteps).toHaveCount(2);
    await expect(merchantSteps.first()).toContainText("Departed from origin country");

    // The merchant asks AliExpress where the parcels are now: its answer in
    // English and in the shopper's language, as it gave it and as it is
    // read. Asking records nothing; recording finds nothing new.
    await page.locator("[data-order-aliexpress-parcels]").click();
    await expect(page).toHaveURL(new RegExp(`${second}/parcels$`));
    await expect(page.locator("[data-parcels-tracking]")).toHaveText("LP00123456FR");
    await expect(page.locator("[data-parcels-answer]")).toHaveCount(0);
    await page.getByRole("button", { name: "Ask AliExpress now" }).click();
    await expect(page.locator("[data-parcels-language]")).toHaveAttribute("data-parcels-language", "fr");
    await expect(page.locator("[data-parcels-answer]")).toHaveCount(2);
    const english = page.locator('[data-parcels-answer="en_US"]');
    const englishParcel = english.locator('[data-parcels-parcel="LP00123456FR"]');
    await expect(englishParcel).toHaveAttribute("data-parcel-status", "in_transit");
    await expect(englishParcel).toContainText("YunExpress");
    await expect(englishParcel.locator("ol li")).toHaveCount(2);
    await expect(englishParcel.locator("ol li").first()).toContainText("Departed from origin country");
    await expect(english.locator("[data-parcels-said]")).toContainText("tracking_detail_line_list");
    const french = page.locator('[data-parcels-answer="fr_FR"]');
    await expect(french.locator('[data-parcels-parcel="LP00123456FR"] ol li').first()).toContainText(
      "Départ du pays d'origine",
    );
    await page.getByRole("button", { name: "Record what AliExpress says" }).click();
    await expect(page.getByRole("status")).toContainText("Nothing new to record");
    await page.locator("[data-parcels-back]").click();
    await expect(page).toHaveURL(new RegExp(`${second}$`));

    // The shopper leaves the order's page open in another tab: what comes
    // next of the parcel shows on it without a load (#856).
    const left = await page.context().newPage();
    await left.goto(`${app.url}/orders/${secondId}`);
    const leftParcel = left.locator('[data-order-parcel="LP00123456FR"]');
    await expect(leftParcel).toHaveAttribute("data-parcel-status", "in_transit");
    await left.evaluate(() => ((window as any).stayed = true));

    // The courier fails to hand the parcel over: the merchant's orders say
    // a parcel needs a look, and the list of those says which and why.
    aliexpress.failDelivery(auto.id);
    const watched = page.locator('[data-watched-parcel="LP00123456FR"]');
    await page.goto(`/t/${slug}/orders?parcels=watch`);
    await expect(watched).toHaveAttribute("data-parcel-status", "failed_attempt", { timeout: 15_000 });
    await expect(watched.locator('[data-parcel-why="trouble"]')).toHaveText("In trouble");
    await expect(watched.locator('[data-parcel-why="late"]')).toHaveCount(0);
    await watched.getByRole("link").click();
    await expect(page).toHaveURL(new RegExp(`${second}$`));
    await page.goto(`/t/${slug}/orders`);
    await page.locator("[data-parcels-to-watch] a").click();
    await expect(watched).toBeVisible();
    await expect(leftParcel).toHaveAttribute("data-parcel-status", "failed_attempt", { timeout: 15_000 });

    // The shopper was mailed the trouble, the shop having turned no parcel
    // mail off (it mails in English alone).
    const problemMail = await mailTo(request, shopper, "A problem with the delivery of your ");
    expect(problemMail.html).toContain("LP00123456FR");
    expect(problemMail.html).toContain("The carrier says: Delivery attempt failed");
    // The merchant turns that mail off and leaves the others on. The parcel
    // then reaches its shopper: they are mailed so, once, with what the
    // carrier said, and the order's page says it.
    await page.goto(`/t/${slug}/mail?tab=mails`);
    await expect(page.locator('[data-parcel-mails] [data-parcel-mail="parcel_delivered"] input')).toBeChecked();
    await page.locator('[data-parcel-mails] [data-parcel-mail="parcel_problem"] input').uncheck();
    await page.getByRole("button", { name: "Save parcel news" }).click();
    await expect(page.getByRole("status")).toContainText("Saved: your shoppers are mailed these steps");
    await expect(page.locator('[data-parcel-mails] [data-parcel-mail="parcel_delivered"] input')).toBeChecked();
    await expect(page.locator('[data-parcel-mails] [data-parcel-mail="parcel_problem"] input')).not.toBeChecked();
    const deliveredMails = await mailCountOf(request, shopper, "Delivered: your ");
    aliexpress.deliver(auto.id);
    const deliveredMail = await mailTo(request, shopper, "Delivered: your ", deliveredMails);
    expect(deliveredMail.html).toContain("LP00123456FR");
    expect(deliveredMail.html).toContain("The carrier says: Package delivered");
    await page.goto(second);
    await expect(page.locator('[data-order-parcel="LP00123456FR"] [data-parcel-mail="parcel_delivered"]')).toHaveAttribute(
      "data-mailed",
      "mailed",
      { timeout: 15_000 },
    );
    await expect(page.locator('[data-order-parcel="LP00123456FR"]')).toHaveAttribute("data-parcel-status", "delivered");
    expect(await mailCountOf(request, shopper, "Delivered: your ")).toBe(deliveredMails + 1);
    // The page left open says so too, its four legs done, and was not loaded again.
    await expect(leftParcel).toHaveAttribute("data-parcel-status", "delivered", { timeout: 15_000 });
    await expect(leftParcel.locator(".parcel-progress")).toHaveAttribute("data-parcel-progress", "4");
    expect(await left.evaluate(() => (window as any).stayed), "the open order page was not loaded again").toBe(true);
    await left.close();
    expect(await mailCountOf(request, shopper, "On its way: your ")).toBe(1);
    // Delivered, it needs no look any more.
    await page.goto(`/t/${slug}/orders?parcels=watch`);
    await expect(page.locator("[data-parcels-watch]")).toContainText("No parcel needs a look.", { timeout: 15_000 });
    await page.goto(`/t/${slug}/orders`);
    await expect(page.locator("[data-parcels-to-watch]")).toHaveCount(0);
    // Its mail links to the same page, which now says the parcel is there
    // and no longer when it was expected.
    expect(unescapeSlashes(deliveredMail.html)).toContain(`href="${tracking}"`);
    await followed.goto(tracking!);
    await expect(followedParcel).toHaveAttribute("data-parcel-status", "delivered");
    await expect(followedParcel.locator(".parcel-progress")).toHaveAttribute("data-parcel-progress", "4");
    await expect(followed.locator("[data-tracking-expected]")).toHaveCount(0);
    await stranger.close();

    // AliExpress closes a third order it had taken, the money taken, and
    // pushes so: the shop's order is not cancelled. Its goods are told
    // missing and its page proposes the other colour in their place (#993).
    const third = `/t/${slug}/orders/${await buyRoses(page, request, stripe, webhookUrl, 1)}`;
    const thirdIntent = stripe.lastIntent()!;
    await forwardIs(page, third, "placed");
    await page.goto(third);
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid", { timeout: 15_000 });
    const closing = aliexpress.orders[2];
    aliexpress.close(closing.id);
    expect((await aliexpress.push(request, pushUrl, closing.id, "OrderClosed")).status()).toBe(200);
    await page.goto(third);
    const card = page.locator("[data-order-replacements]");
    await expect(async () => {
      await page.reload();
      await expect(card.locator("[data-replacement-missing]")).toHaveAttribute(
        "data-replacement-missing",
        "Cat Tunnel Deluxe · Rose × 1",
      );
    }).toPass({ timeout: 20_000 });
    await expect(card.locator("[data-replacement-reason]")).toHaveText(
      "AliExpress closed its order for these goods without shipping them.",
    );
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid");
    await expect(page.locator(`[data-order-aliexpress-order="${closing.id}"]`)).toContainText("closed by AliExpress");
    // Until these goods are settled the order is not marked as fulfilled:
    // its page says what waits, and offering nothing is a choice too (#1081).
    await expect(page.locator("[data-order-fulfil-waits]")).toContainText("missing and nothing is settled");
    await expect(page.getByRole("button", { name: "Mark as fulfilled" })).toHaveCount(0);
    await expect(card.locator("[data-replacement-drop]")).toBeVisible();
    // The shopper paid and nothing is on its way: the page says the day the
    // goods are refunded on their own, the AliExpress card no longer says
    // the order was cancelled, and the list marks and counts it (#1096).
    await expect(page.locator('[data-order-unsent="goods"]')).toContainText("these goods are refunded");
    await expect(page.locator("[data-order-aliexpress]")).toContainText("told missing under Replacements");
    await expect(page.locator("[data-order-aliexpress]")).not.toContainText("the shopper's money given back");
    await expect(async () => {
      await page.goto(`/t/${slug}/orders?unsent=1`);
      await expect(page.locator("[data-order]")).toHaveCount(1);
    }).toPass({ timeout: 20_000 });
    await expect(page.locator("[data-orders-unsent]")).toHaveAttribute("data-orders-unsent", "1");
    await expect(page.locator("[data-order-unsent]")).toHaveAttribute("data-order-unsent", "goods");
    await expect(page.getByLabel("Goods nobody sends")).toBeChecked();
    await page.goto(`/t/${slug}/orders`);
    await expect(page.locator("[data-order-unsent]")).toHaveCount(1);
    await page.goto(third);
    const refundsBefore = stripe.refunds.length;
    const placedBefore = aliexpress.orders.length;

    // Offered: the shopper has the shop's days, and without an answer the
    // goods alone are refunded.
    await card.getByRole("button", { name: "Offer to the shopper" }).click();
    await expect(page.getByRole("status")).toContainText("Offered to the shopper.");
    await expect(card.locator("[data-replacement-offered]")).toContainText(
      "these goods are refunded and the rest of the order goes on",
    );
    await expect(page.locator("[data-order-fulfil-waits]")).toContainText("choosing a replacement");
    await expect(page.getByRole("button", { name: "Mark as fulfilled" })).toHaveCount(0);
    expect(stripe.refunds).toHaveLength(refundsBefore);

    // The shopper takes the other colour, cheaper: the order stays worth
    // what was charged, the difference goes back, and the other colour, and
    // it alone, is bought on AliExpress.
    await card.getByRole("button", { name: "The shopper takes this one" }).click();
    await expect(page.getByRole("status")).toContainText("Replaced");
    await expect(page.locator('[data-replacement-answer="accepted"]')).toContainText("2.62 € refunded");
    await expect(page.locator("[data-order-fulfil-waits]")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Mark as fulfilled" })).toBeVisible();
    await expect
      .poll(() => stripe.refunds.at(-1), { timeout: 20_000 })
      .toEqual({ payment_intent: thirdIntent.id, amount: 262 });
    expect(stripe.refunds).toHaveLength(refundsBefore + 1);
    await expect.poll(() => aliexpress.orders.length, { timeout: 30_000 }).toBe(placedBefore + 1);
    await expect(async () => {
      await page.reload();
      await expect(card.locator("[data-replacement-purchases]")).toContainText("Replacement placed on AliExpress");
    }).toPass({ timeout: 20_000 });
    await expect(page.locator("[data-order-status]")).toHaveAttribute("data-order-status", "paid");
    await expect(page.locator("[data-order-total]")).toContainText("8.62");
    // The exchange has its documents beside the invoice: a credit note for
    // what did not go and the refund's, an invoice for what was sent.
    await expect(async () => {
      await page.reload();
      await expect(page.locator("[data-order-documents] [data-document]")).toHaveCount(4);
    }).toPass({ timeout: 20_000 });
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("a merchant picks the warehouse a product ships from, and shoppers never see it", async ({ page, request }) => {
  test.setTimeout(150_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  // Roses from China and France, blue from China only; France costs more.
  aliexpress.skus.splice(
    0,
    aliexpress.skus.length,
    { id: "12000037001", colour: "Rose", shipsFrom: "China", price: "4.31", stock: 120 },
    { id: "12000037002", colour: "Blue", shipsFrom: "China", price: "5.50", stock: 30 },
    { id: "12000037003", colour: "Rose", shipsFrom: "France", price: "6.00", stock: 8 },
  );
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await productTab(page, "Options & variants");
    await expect(page.locator("[data-variant]")).toHaveCount(3);
    await expect(page.getByText("Not on sale")).toHaveCount(0);

    // France it is: the others stay on the page, off sale.
    const visibility = (name: string) => page.getByLabel(`Shoppers see ${name}`, { exact: true });
    const saveVisibility = (name: string) =>
      page.locator("[data-option]", { hasText: name }).getByRole("button", { name: "Save visibility" }).click();
    await expect(visibility("Ships From").locator("option")).toHaveText([
      "Yes, they choose",
      "No, always China",
      "No, always France",
    ]);
    await visibility("Ships From").selectOption("France");
    await saveVisibility("Ships From");
    await expect(page.getByRole("status")).toContainText("Option hidden from shoppers.");
    await expect(visibility("Ships From")).toHaveValue("France");
    await expect(page.locator("[data-option-hidden]")).toHaveAttribute("data-option-hidden", "France");
    await expect(page.locator("[data-variant]")).toHaveCount(3);
    await expect(page.locator("[data-variant]", { hasText: "Not on sale" })).toHaveCount(2);
    await expect(page.locator("[data-variant]", { hasText: "Ships From: France" })).not.toContainText("Not on sale");
    // Only what France has can be hidden on top of it.
    await expect(visibility("Colour").locator("option")).toHaveText(["Yes, they choose", "No, always Rose"]);

    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    const webhookUrl = (await page.locator("[data-webhook-url]").textContent())?.trim() ?? "";
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    // The variants the shop's page says its menus pick.
    const picks = () =>
      page.locator("script[data-variants]").evaluate((data) => JSON.parse(data.textContent ?? "{}").variants as unknown[]);

    // The shop asks for a colour, and only France's, at France's price.
    await page.goto(`${app.url}/p/cat-tunnel-deluxe`);
    await expect(page.getByLabel("Ships From")).toHaveCount(0);
    await expect(page.getByLabel("Colour").locator("option")).toHaveText(["Rose"]);
    expect(await picks()).toHaveLength(1);
    await expect(page.locator(".buy [data-price]")).toHaveText("12,00€");

    // Bought and placed: the order names the rose, and AliExpress gets the
    // French one.
    const order = `/t/${slug}/orders/${await buyRoses(page, request, stripe, webhookUrl, 1)}`;
    const line = page.locator('[data-order-line="Cat Tunnel Deluxe"]');
    // The merchant's page reads the read model, a moment behind the payment.
    await page.goto(order);
    await expect(line).toContainText("Rose", { timeout: 15_000 });
    await expect(line).not.toContainText("France");
    await page.getByRole("button", { name: "Place on AliExpress" }).click();
    await forwardIs(page, order, "placed");
    expect(aliexpress.orders[0].items[0].sku_attr).toBe(aliexpress.skuAttr(aliexpress.sku("12000037003")));

    // Every option hidden, the shop has nothing to ask.
    await page.goto(`${productUrl}?tab=variants`);
    await visibility("Colour").selectOption("Rose");
    await saveVisibility("Colour");
    await expect(page.getByRole("status")).toContainText("Option hidden from shoppers.");
    await expect(async () => {
      await page.goto(`${app.url}/p/cat-tunnel-deluxe`);
      await expect(page.getByLabel("Colour")).toHaveCount(0, { timeout: 1000 });
    }).toPass({ timeout: 20_000 });
    await expect(page.locator("[data-variants]")).toHaveCount(0);
    await page.getByRole("button", { name: "Ajouter au panier" }).click();
    await expect(page.locator("[data-cart-drawer].open .drawer-panel")).toContainText("Cat Tunnel Deluxe");

    // Shown again, shoppers choose everything.
    await page.goto(`${productUrl}?tab=variants`);
    for (const option of ["Colour", "Ships From"]) {
      await visibility(option).selectOption({ label: "Yes, they choose" });
      await saveVisibility(option);
      await expect(page.getByRole("status")).toContainText("Shoppers choose this option again.");
    }
    await expect(page.locator("[data-option-hidden]")).toHaveCount(0);
    await expect(page.getByText("Not on sale")).toHaveCount(0);
    await expect(async () => {
      await page.goto(`${app.url}/p/cat-tunnel-deluxe`);
      await expect(page.getByLabel("Ships From")).toHaveCount(1, { timeout: 1000 });
    }).toPass({ timeout: 20_000 });
    expect(await picks()).toHaveLength(3);
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("a shopper pays what AliExpress asks at the moment of paying", async ({ page, request }) => {
  test.setTimeout(150_000);
  await fakeStripeJs(page);
  const aliexpress = new FakeAliexpress();
  const stripe = new FakeStripe();
  await aliexpress.start();
  await stripe.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
    await page.goto(`/t/${slug}/payments`);
    await page.getByLabel("Publishable key").fill("pk_test_e2e");
    await page.getByLabel("Secret key").fill("sk_test_e2e");
    await page.getByLabel("Webhook signing secret").fill("whsec_e2e");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("Stripe connected.");
    await app.start(request, await mintKey(page, slug, true), 1);

    await fillCheckout(page, 1);
    const pay = page.getByRole("button", { name: /^Payer ma commande/ });
    const total = page.locator("[data-place-total]");
    await expect(total).toContainText("8,62");

    // AliExpress ran out while the shopper filled the form: nothing is opened
    // with Stripe, so nothing has to be refunded later.
    aliexpress.sku("12000037001").stock = 0;
    await pay.click();
    // The answer comes from a saga, a second or two after the click and now
    // and then a few more on three nodes: the page waits fifteen for it.
    await expect(page.getByText("il n'en reste pas assez")).toBeVisible({ timeout: 15_000 });
    expect(stripe.lastIntent()).toBeUndefined();

    // It has some again, dearer; the checkout says so once read.
    aliexpress.sku("12000037001").stock = 120;
    aliexpress.sku("12000037001").price = "5.00";
    await expect(async () => {
      await page.goto(`${app.url}/checkout`);
      await expect(total).toContainText("10,00", { timeout: 1000 });
    }).toPass({ timeout: 20_000 });

    // The price moves again before the shopper pays: refused, with the new
    // total to confirm, and the payment opens at that total.
    aliexpress.sku("12000037001").price = "6.00";
    await pay.click();
    await expect(page.getByText("Un prix a changé")).toBeVisible({ timeout: 15_000 });
    expect(stripe.lastIntent()).toBeUndefined();
    // The page is priced from the catalog's read model, a moment behind the
    // price the refusal just recorded: load it again until it says so.
    await expect(async () => {
      await page.goto(`${app.url}/checkout`);
      await expect(total).toContainText("12,00", { timeout: 1000 });
    }).toPass({ timeout: 20_000 });
    await pay.click();
    await expect(page).toHaveURL(/\/checkout\/complete\?.*redirect_status=succeeded/, { timeout: 30_000 });
    expect(stripe.lastIntent()!.amount).toBe(1200);
    expect(aliexpress.badSignatures).toBe(0);
  } finally {
    await stripe.stop();
    await aliexpress.stop();
  }
});

test("a small move in what AliExpress asks leaves a price alone, by the shop's tolerance", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    const productUrl = await importedShop(page, aliexpress);
    const slug = new URL(productUrl).pathname.split("/")[2];
    const reads = () => aliexpress.calls.filter((call) => call === "aliexpress.ds.product.get").length;

    await page.goto(`/t/${slug}/aliexpress?tab=settings`);
    await page.getByLabel("Price tolerance (%)").fill("21");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page).toHaveURL(/error=invalid_price_tolerance/);
    await page.getByLabel("Price tolerance (%)").fill("5");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress settings saved.");
    await expect(page.getByLabel("Price tolerance (%)")).toHaveValue("5.00");

    // 4.40 gives 8.80, within 5 % of 8.62: the sweep reads it and leaves it.
    await page.goto(`${productUrl}?tab=variants`);
    const price = page.getByLabel("Price of Colour: Rose");
    await expect(price).toHaveValue("8.62");
    aliexpress.sku("12000037001").price = "4.40";
    const before = reads();
    await expect.poll(reads, { timeout: 20_000 }).toBeGreaterThan(before + 1);
    await page.reload();
    await expect(price).toHaveValue("8.62");

    // A member asking gets the rule's price to the cent.
    await productTab(page, "AliExpress");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByRole("status")).toContainText("Read again from AliExpress.");
    await productTab(page, "Options & variants");
    await expect(price).toHaveValue("8.80");

    // Past the tolerance, the sweep follows on its own.
    aliexpress.sku("12000037001").price = "5.00";
    await page.goto(`${productUrl}?tab=variants`);
    await expect(price).toHaveValue("10.00", { timeout: 20_000 });
  } finally {
    await aliexpress.stop();
  }
});

// An import an assistant proposes, from its own search of the supplier: the
// item is read from AliExpress when the proposal is prepared, so the owner
// sees what it costs and what the shop's rule makes of it; approved, it is
// imported as a draft into the category.
test("an assistant proposes an import, and the approved item lands as a draft in its category", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    await registerWithEmail(page, uniqueEmail("importer"));
    const { name, slug } = uniqueTenant("Ali Agent");
    await createTenant(page, name);
    const company = await setLegalIdentity(page, slug);
    await page.goto(company.companyUrl);
    await page.getByRole("button", { name: "Connect the AliExpress account" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress account connected.");
    await page.goto(`/t/${slug}/aliexpress`);
    await page.getByLabel("Ships to (country)").fill("FR");
    await page.getByLabel("Worded in (language)").fill("fr");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("status")).toContainText("AliExpress settings saved.");
    await page.goto(`/t/${slug}/categories`);
    await page.getByLabel("Name").fill("Tunnels");
    await page.getByRole("button", { name: "Create category" }).click();
    await expect(page).toHaveURL(new RegExp(`/t/${slug}/categories/[0-9A-Z]{26}\\?`));
    const categoryId = new URL(page.url()).pathname.split("/").at(-1)!;

    await page.goto("/auth/agent-keys");
    const form = page.locator("[data-agent-key-form]");
    await expect(form).toBeVisible({ timeout: 15_000 });
    await form.getByLabel("Label").fill("Claude");
    const grants = form.locator("[data-agent-key-shop]").filter({ hasText: name });
    await grants.getByRole("checkbox", { name: /^products:read/ }).check();
    await grants.getByRole("checkbox", { name: /^proposals:prepare/ }).check();
    await grants.getByRole("checkbox", { name: /^aliexpress:manage/ }).check();
    await form.getByRole("button", { name: "Make the key" }).click();
    const token = (await page.locator("[data-agent-key-token]").textContent())?.trim() ?? "";
    const call = async (tool: string, args: unknown) => {
      const answer = await page.request.post("/mcp", {
        headers: { Authorization: `Bearer ${token}` },
        data: { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } },
      });
      const result = (await answer.json()).result;
      return { refused: result.isError as boolean, text: result.content[0].text as string };
    };

    // The assistant searches the supplier as the shop's page does, for the
    // shop's market, and proposes what it found there.
    const searched = await call("search_supplier", { shop: slug, keyword: "cat tunnel", min_rating: "4.5" });
    expect(searched.refused).toBe(false);
    const found = JSON.parse(searched.text);
    expect(aliexpress.searches.at(-1)!.get("keyWord")).toBe("cat tunnel");
    expect(aliexpress.searches.at(-1)!.get("countryCode")).toBe("FR");
    expect(found.total).toBe(3);
    const item = found.results.find((result: { ae_product_id: string }) => result.ae_product_id === PRODUCT_ID);
    expect(item.title).toBe("Cat Tunnel Deluxe");
    expect(item.price).toBe("4.31");
    expect(item.in_shop).toBe("no");

    const proposed = await call("propose_import", {
      shop: slug,
      products: [item.address, "not an item"],
      category_id: categoryId,
      reason: "It sells elsewhere at three times its cost.",
    });
    expect(proposed.refused).toBe(false);
    const said = JSON.parse(proposed.text);
    expect(said.prepared).toHaveLength(1);
    expect(said.prepared[0].name).toBe("Cat Tunnel Deluxe");
    expect(said.left_out).toHaveLength(1);
    // Nothing is imported before a person says yes.
    expect(JSON.parse((await call("list_products", { shop: slug, status: "draft" })).text).products).toHaveLength(0);

    // The owner reads what it costs and what the rule makes of it.
    await page.goto(`/t/${slug}/proposals/${said.prepared[0].proposal_id}`);
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Cat Tunnel Deluxe");
    await expect(page.locator("main")).toContainText("Import from the supplier");
    await expect(page.locator("main")).toContainText("What the supplier charges");
    await expect(page.locator("main")).toContainText("The price the shop's rule gives");
    await expect(page.getByLabel("Category (its id)")).toHaveValue(categoryId);
    await page.getByRole("button", { name: "Approve", exact: true }).click();
    await expect(page.locator("[data-proposal-status]").first()).toHaveAttribute("data-proposal-status", /approved|applied/);

    // The import that exists does the rest: a draft, in the category.
    await expect(async () => {
      const drafts = JSON.parse((await call("list_products", { shop: slug, category_id: categoryId })).text).products;
      expect(drafts).toHaveLength(1);
      expect(drafts[0].status).toBe("draft");
      expect(drafts[0].name).toBe("Cat Tunnel Deluxe");
    }).toPass({ timeout: 30_000 });
    // Proposed again, it is one the shop sells already.
    const again = JSON.parse(
      (await call("propose_import", { shop: slug, products: [PRODUCT_ID], category_id: categoryId, reason: "x" })).text,
    );
    expect(again.prepared).toHaveLength(0);
    expect(again.left_out[0].why).toContain("the shop sells it already");
    // And the search says so before it is asked.
    const sold = JSON.parse((await call("search_supplier", { shop: slug, keyword: "cat tunnel" })).text);
    expect(sold.results.find((result: { ae_product_id: string }) => result.ae_product_id === PRODUCT_ID).in_shop).toBe("linked");
  } finally {
    await aliexpress.stop();
  }
});

test("a merchant finds products by keyword and imports the ticked ones into a category", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  try {
    const slug = await connectedShop(page, "Ali Find Shop");
    await page.goto(`/t/${slug}/categories`);
    await page.getByLabel("Name").fill("Tunnels");
    await page.getByRole("button", { name: "Create category" }).click();
    await expect(page).toHaveURL(new RegExp(`/t/${slug}/categories/[0-9A-Z]{26}\\?`));
    const categoryId = new URL(page.url()).pathname.split("/").at(-1)!;

    // From the category's page, a search for what it is named after, asked
    // for the shop's market.
    await page.getByRole("link", { name: "Find products on AliExpress" }).click();
    await expect(page).toHaveURL(new RegExp(`/t/${slug}/aliexpress/find\\?`));
    await expect(page.getByLabel("Keyword")).toHaveValue("Tunnels");
    const results = page.locator("[data-find-results]");
    await expect(results).toHaveAttribute("data-find-results", "3");
    await expect(results).toHaveAttribute("data-find-total", "3");
    const asked = aliexpress.searches.at(-1)!;
    expect(asked.get("keyWord")).toBe("Tunnels");
    expect(asked.get("countryCode")).toBe("FR");
    expect(asked.get("currency")).toBe("EUR");
    expect(asked.get("local")).toBe("fr_FR");
    expect(asked.get("categoryId")).toBeNull();
    const deluxe = page.locator(`[data-found="${PRODUCT_ID}"]`);
    const mini = page.locator('[data-found="1005009000000002"]');
    const dog = page.locator('[data-found="1005009000000003"]');
    await expect(deluxe).toContainText("Cat Tunnel Deluxe");
    await expect(deluxe.locator("[data-found-price]")).toContainText("4.31");
    await expect(deluxe).toContainText("1,000+");
    await expect(deluxe).toContainText("4.8 ★ (96.5 % good)");
    await expect(deluxe).toHaveAttribute("data-found-held", "no");

    // A minimum rating narrows the page read: what nobody rated goes with
    // what is rated lower. A price range does too.
    await page.getByLabel("Rating", { exact: true }).selectOption("4.5");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(results).toHaveAttribute("data-find-results", "1");
    await expect(results).toContainText("1 of the 3 on this page pass the filters");
    await expect(deluxe).toBeVisible();
    await page.getByLabel("Rating", { exact: true }).selectOption("");
    await page.getByLabel("Price from (EUR)").fill("2");
    await page.getByLabel("Price to (EUR)").fill("5");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(results).toHaveAttribute("data-find-results", "2");
    await expect(dog).toHaveCount(0);

    // The delivery is read on request, for a result whose address names a
    // combination; the other says it was not read.
    await page.getByLabel("Price from (EUR)").fill("");
    await page.getByLabel("Price to (EUR)").fill("");
    await page.getByLabel(/Read what delivering each result to FR costs and takes/).check();
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(results).toHaveAttribute("data-find-results", "3");
    await expect(deluxe.locator("[data-found-delivery]")).toHaveText("Free · 7–12 days · from CN");
    await expect(mini.locator("[data-found-delivery]")).toHaveText("Not read");
    await expect(page.locator("[data-find-unread]")).toHaveAttribute("data-find-unread", "1");
    expect(aliexpress.calls).toContain("aliexpress.ds.freight.query");
    // A filter on it leaves out what does not pass, and keeps what was not
    // read.
    await page.getByLabel("Shipped from (country)").fill("fr");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(results).toHaveAttribute("data-find-results", "1");
    await expect(mini).toBeVisible();
    await page.getByLabel("Shipped from (country)").fill("");
    await page.getByLabel("Delivered within (days)").fill("12");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(results).toHaveAttribute("data-find-results", "3");

    // One of AliExpress's own categories alone: a search of its own.
    await dog.getByRole("link", { name: "Only its category" }).click();
    await expect(page.locator("[data-find-ae-category]")).toHaveAttribute("data-find-ae-category", "200009999");
    await expect(results).toHaveAttribute("data-find-results", "1");
    expect(aliexpress.searches.at(-1)!.get("categoryId")).toBe("200009999");
    await page.getByRole("link", { name: "Search every category" }).click();
    await expect(results).toHaveAttribute("data-find-results", "3");

    // Nothing ticked imports nothing; the ticked result is imported as a
    // draft, filed in the category the search was opened from.
    await expect(page.getByLabel("File the drafts in")).toHaveValue(categoryId);
    await page.getByRole("button", { name: "Import the ticked products" }).click();
    await expect(page).toHaveURL(/error=no_product_ticked/);
    await page.getByRole("checkbox", { name: "Select Cat Tunnel Deluxe" }).check();
    await page.getByRole("button", { name: "Import the ticked products" }).click();
    await expect(page.getByRole("status")).toContainText("1 import started");
    await expect(page.getByLabel("Keyword")).toHaveValue("Tunnels");
    await expect(async () => {
      await page.reload();
      await expect(deluxe).toHaveAttribute("data-found-held", "linked", { timeout: 1000 });
    }).toPass({ timeout: 30_000 });
    await expect(page.getByRole("checkbox", { name: "Select Cat Tunnel Deluxe" })).toBeDisabled();
    await expect(mini).toHaveAttribute("data-found-held", "no");
    await expect(async () => {
      await page.goto(`/t/${slug}/products?category=${categoryId}&status=all`);
      await expect(page.locator("[data-product]")).toHaveCount(1, { timeout: 1000 });
    }).toPass({ timeout: 30_000 });
    await expect(page.locator("[data-product]")).toContainText("Cat Tunnel Deluxe");
    await expect(page.locator("[data-product]")).toHaveAttribute("data-product-status", "draft");
  } finally {
    await aliexpress.stop();
  }
});

test("a study's products at the supplier are counted by a search, and taken by its owner", async ({ page }) => {
  const aliexpress = new FakeAliexpress();
  await aliexpress.start();
  // The keyword source says which countries a study may be of.
  const source = new FakeDataforseo();
  await source.start();
  try {
    const slug = await connectedShop(page, "Ali Count Shop");
    const seed = `tunnel chat ${Date.now()}`;
    await page.goto("/research/new");
    await page.getByLabel("Name").fill("Tunnels for cats");
    await page.getByLabel("Seed keywords, one a line").fill(seed);
    await page.getByRole("button", { name: "Start the study" }).click();
    await expect(page.getByRole("status")).toContainText("Study started.");
    const studyUrl = page.url().split("?")[0];
    await expect(page.getByLabel("Good products found at the supplier")).toHaveValue("");

    // The study's page offers the count with the shop whose company has an
    // account; the search is the study's first keyword.
    const countAt = page.locator("[data-study-count-at] a");
    await expect(async () => {
      await page.goto(studyUrl);
      await expect(countAt).toHaveCount(1, { timeout: 1000 });
    }).toPass({ timeout: 15_000 });
    await countAt.click();
    await expect(page).toHaveURL(new RegExp(`/t/${slug}/aliexpress/find\\?`));
    await expect(page.getByLabel("Keyword")).toHaveValue(seed);
    await expect(page.locator("[data-find-results]")).toHaveAttribute("data-find-total", "3");
    expect(aliexpress.searches.at(-1)!.get("keyWord")).toBe(seed);

    // Narrowed to one of AliExpress's categories, the count offered is that
    // search's. It waits on the study, and counts once taken.
    await page.locator('[data-found="1005009000000002"]').getByRole("link", { name: "Only its category" }).click();
    await expect(page.locator("[data-find-results]")).toHaveAttribute("data-find-total", "2");
    await page.getByRole("button", { name: "Offer 2 to the study « Tunnels for cats »" }).click();
    await expect(page).toHaveURL(new RegExp(`${new URL(studyUrl).pathname}\\?`));
    await expect(page.getByRole("status")).toContainText("Offered: take it or dismiss it below.");
    const card = page.locator("[data-study-suggested]");
    await expect(card).toHaveAttribute("data-study-suggested", "aliexpress_search");
    await expect(card).toContainText("The count of a search of yours at AliExpress.");
    await expect(card.locator("[data-suggested-products]")).toHaveAttribute("data-suggested-products", "2");
    await expect(card.locator("[data-suggested-reason]")).toContainText(`AliExpress finds 2 results for « ${seed} » in its category 200003696, for FR in EUR`);
    await expect(page.getByLabel("Good products found at the supplier")).toHaveValue("");
    await card.getByRole("button", { name: "Take these" }).click();
    await expect(page.getByRole("status")).toContainText("Taken: the study is scored with it.");
    await expect(page.getByLabel("Good products found at the supplier")).toHaveValue("2");
  } finally {
    await source.stop();
    await aliexpress.stop();
  }
});
