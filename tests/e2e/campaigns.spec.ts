import { expect, test } from "@playwright/test";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { crc32, deflateSync } from "node:zlib";
import { registerWithEmail, uniqueEmail } from "./email";
import { FakeGoogle } from "./google";
import { productTab } from "./forms";
import { addShippingMethod, connectStripe } from "./shop";
import { PNG, publishProduct } from "./storefront";
import { FakeStripe } from "./stripe";
import { setLegalIdentity } from "./tenants";
import { createTenant, uniqueTenant } from "./tenants";

// A shop's Shopping campaigns, a country at a time, end to end against a
// stand-in for Google (google.ts): the page says what the shop still
// waits for, a member fills the campaign's settings and prepares it, reads
// the whole of it as a proposal, changes a value and approves. Only then
// is it created at Google Ads, paused, with an ad group a category, for
// that country's feed alone. Set running from the page, it says since when
// it runs and to leave it alone for three weeks. A second country has a
// path of its own to walk first (its language, what the catalog says in
// it, a member's word on payments, VAT, legal pages and feed), then gets a
// campaign of its own, with its own budget, and is paused alone. Last, the
// country whose Shopping campaign runs gets a Demand Gen campaign beside
// it, once the shop has a logo large enough: the same feed, one ad signed
// with the logo set on a square, and no bid.

test("a shop prepares a campaign a country, approves each and runs or pauses each alone", async ({ page }) => {
  const google = new FakeGoogle();
  await google.start();
  try {
    await registerWithEmail(page, uniqueEmail("campaign"));
    const shop = uniqueTenant("Campaign");
    await createTenant(page, shop.name);

    // A category with a product in it, and one kept out of ads.
    await page.goto(`/t/${shop.slug}/categories`);
    await page.getByLabel("Name").fill("Arbres a chat");
    await page.getByRole("button", { name: "Create category" }).click();
    await expect(page.getByRole("status")).toContainText("Category created.");
    const categoryId = new URL(page.url()).pathname.split("/").at(-1)!;
    const productUrl = (await publishProduct(page, shop.slug, "Arbre a chat", "49.90", "Arbres a chat")).split("?")[0];
    const productId = new URL(productUrl).pathname.split("/").at(-1)!;

    google.adsAccounts = [{ id: "1111111111", name: "Acme", currency: "EUR", timeZone: "UTC" }];
    google.merchantAccounts = [{ accountId: "5550001", accountName: "Acme" }];
    google.merchantProducts = [{ offerId: productId, ads: "approved", listings: "approved" }];

    // Nothing is ready: the page says what is missing, and offers no form.
    await page.goto(`/t/${shop.slug}/ads`);
    await page.getByRole("link", { name: "Campaigns", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/ads/campaigns$`));
    const shopping = page.locator("[data-campaign=shopping]");
    const check = (key: string) => shopping.locator(`[data-campaign-check=${key}]`);
    // Its home country, to start with.
    await expect(shopping).toHaveAttribute("data-country", "FR");
    for (const key of ["account", "conversion", "country", "products", "label", "launch"]) {
      await expect(check(key)).toHaveAttribute("data-met", "false");
    }
    await expect(check("launch")).toContainText("The company's details are filled");
    await expect(shopping.locator("[data-campaign-not-ready]")).toBeVisible();
    await expect(shopping.locator("[data-campaign-form]")).toHaveCount(0);

    // The Google account, with its Google Ads and Merchant Center accounts.
    await page.goto(`/t/${shop.slug}/google`);
    await page.getByRole("button", { name: "Connect a Google account" }).click();
    await expect(page.getByRole("status")).toContainText("Google account connected.");
    await page
      .getByRole("group", { name: "The Google Ads accounts this Google account reaches" })
      .getByRole("radio", { name: /111-111-1111/ })
      .check();
    await page.getByRole("button", { name: "Save the Google Ads account" }).click();
    await expect(page.getByRole("status")).toContainText("Google Ads account saved.");
    await page
      .getByRole("group", { name: "The Merchant Center accounts this Google account reaches" })
      .getByRole("radio", { name: /5550001/ })
      .check();
    await page.getByRole("button", { name: "Save the Merchant Center account" }).click();
    await expect(page.getByRole("status")).toContainText("Merchant Center account saved.");

    // The tag that counts the sales, and the feed's label for campaigns.
    await page.goto(`/t/${shop.slug}/google-tag`);
    const tag = page.locator("[data-google-tag]");
    await tag.getByLabel("Google Ads conversion ID").fill("AW-123456789");
    await tag.getByLabel("Label of the sale conversion").fill("SaLe_1");
    await tag.getByRole("button", { name: "Save the tag" }).click();
    await expect(page.getByRole("status")).toContainText("Tag saved");
    await page.goto(`/t/${shop.slug}/feed`);
    await page.getByLabel("Label for campaigns").selectOption({ label: "Custom label 3" });
    await page.getByRole("button", { name: "Save the label" }).click();
    await expect(page.getByRole("status")).toContainText("Label saved.");

    // What the launch path asks before ads: what the product costs, the
    // company, a legal page, delivery and returns, and a member's word on
    // what timada cannot check.
    await page.goto(productUrl);
    await productTab(page, "Cost & margin");
    await page.getByLabel("Cost of one (EUR)").fill("10");
    await page.getByRole("button", { name: "Record what it costs" }).click();
    await expect(page.getByRole("status")).toContainText("Costs saved.");
    await setLegalIdentity(page, shop.slug);
    await addShippingMethod(page, shop.slug, "Colis suivi", "4,90", "France FR");
    await page.getByLabel("Return window, in days").fill("30");
    await page.getByRole("button", { name: "Set return terms" }).click();
    await expect(page.getByRole("status")).toContainText("Return terms set.");
    await page.goto(`/t/${shop.slug}/pages`);
    await page.getByRole("link", { name: "New page" }).click();
    await page.locator("#page-title").fill("Mentions légales");
    await page.locator("#page-body").fill("Le site est édité par Acme.");
    await page.getByRole("button", { name: "Save draft" }).click();
    await expect(page.getByRole("status")).toContainText("Draft saved.");
    await page.getByRole("button", { name: "Publish" }).click();
    await expect(page.getByRole("status")).toContainText("Published");
    const legalUrl = page.url().split("?")[0];
    // The path follows what it reads: the button shows once the page
    // published a moment ago counts, without a load. (Loading in a loop
    // around a click given a second lost the run whenever the click took
    // longer: the word was said, and the button to say it gone.)
    for (const step of ["legal", "consent", "test_order"]) {
      await page.goto(`/t/${shop.slug}/launch`);
      await page
        .locator(`[data-launch-step=${step}]`)
        .getByRole("button", { name: "I checked: it holds" })
        .click({ timeout: 15_000 });
      await expect(page.getByRole("status")).toContainText("Noted: it holds.");
    }

    // Ready once Merchant Center was read: the form, with its defaults.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(check("products")).toHaveAttribute("data-met", "true", { timeout: 30_000 });
    await expect(check("categories")).toHaveAttribute("data-met", "true", { timeout: 30_000 });
    await expect(check("launch")).toHaveAttribute("data-met", "true", { timeout: 30_000 });
    for (const key of ["account", "conversion", "country", "label"]) {
      await expect(check(key)).toHaveAttribute("data-met", "true");
    }
    const form = shopping.locator("[data-campaign-form]");
    await expect(form.getByLabel("Campaign name")).toHaveValue(`Shopping · ${shop.name} · FR`);
    await expect(form.getByLabel("Feed label")).toHaveValue("FR");
    await expect(form.getByLabel("Starting bid")).toHaveValue("0.30");
    await expect(form.getByLabel("Phones, in %")).toHaveValue("-55");
    await expect(form.getByLabel("Tablets, in %")).toHaveValue("-40");
    await expect(form.getByLabel("Starts")).toHaveValue("paused");
    await expect(form.getByLabel("Ad groups")).toHaveValue(`${categoryId} Arbres a chat`);

    // A bid above the day's budget is told at once.
    await form.getByLabel("Daily budget").fill("0.20");
    await form.getByRole("button", { name: "Prepare the campaign" }).click();
    await expect(page.getByRole("alert")).toContainText("The bid is more than the campaign may spend in a day.");

    // Prepared: a proposal, and nothing sent to Google Ads.
    await form.getByLabel("Daily budget").fill("15");
    await form.getByRole("button", { name: "Prepare the campaign" }).click();
    await expect(page.getByRole("status")).toContainText("The campaign is prepared.");
    await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/proposals/[^/?]+`));
    const proposalUrl = page.url().split("?")[0];
    await expect(page.locator("[data-proposal-status]")).toHaveAttribute("data-proposal-status", "waiting");
    expect(google.adsMutations).toHaveLength(0);
    const answer = page.locator("[data-proposal-answer]");
    await expect(answer.getByLabel("Daily budget")).toHaveValue("15.00");
    await expect(answer.getByLabel("Country")).toHaveValue("FR");
    await expect(answer.getByLabel("Feed label")).toHaveValue("FR");
    await expect(answer.getByLabel("Ad groups")).toHaveValue(`${categoryId} Arbres a chat`);

    // While it waits, the campaign's page leads to it in place of a form.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(shopping.locator("[data-campaign-waiting]")).toBeVisible({ timeout: 15_000 });
    await expect(shopping.locator("[data-campaign-form]")).toHaveCount(0);
    await shopping.getByRole("link", { name: "read the proposal" }).click();
    await expect(page).toHaveURL(proposalUrl);

    // Approved with the bid raised: created at Google Ads, paused.
    await answer.getByLabel("Starting bid").fill("0,35");
    await page.getByRole("button", { name: "Approve" }).click();
    await expect(page.getByRole("status")).toContainText("Approved");
    await page.goto(proposalUrl);
    await expect(page.locator("[data-proposal-status]")).toHaveAttribute("data-proposal-status", "applied", {
      timeout: 30_000,
    });
    expect(google.adsMutations).toHaveLength(1);
    expect(google.adsCampaigns).toHaveLength(1);
    const created = google.adsCampaigns[0];
    expect(created.name).toBe(`Shopping · ${shop.name} · FR`);
    expect(created.status).toBe("PAUSED");
    expect(created.adGroups.map((group) => group.name)).toEqual(["Arbres a chat"]);
    const operations = google.adsMutations[0];
    const campaign = operations.find((o) => o.campaignOperation)!.campaignOperation.create;
    expect(campaign.shoppingSetting.merchantId).toBe("5550001");
    // France's feed, shown in France alone.
    expect(campaign.shoppingSetting.feedLabel).toBe("FR");
    const placesOf = (batch: Record<string, any>[]) =>
      batch
        .filter((o) => o.campaignCriterionOperation?.create?.location)
        .map((o) => o.campaignCriterionOperation.create.location.geoTargetConstant);
    expect(placesOf(operations)).toEqual(["geoTargetConstants/2250"]);
    expect(operations.find((o) => o.campaignBudgetOperation)!.campaignBudgetOperation.create.amountMicros).toBe(
      "15000000",
    );
    expect(operations.find((o) => o.adGroupOperation)!.adGroupOperation.create.cpcBidMicros).toBe("350000");
    const shown = operations
      .filter((o) => o.adGroupCriterionOperation)
      .map((o) => o.adGroupCriterionOperation.create)
      .find((criterion) => criterion.listingGroup.caseValue?.productCustomAttribute.value);
    expect(shown.listingGroup.caseValue.productCustomAttribute).toEqual({
      index: "INDEX3",
      value: categoryId.toLowerCase(),
    });

    // The page says what Google Ads holds; set running, it says since when.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(shopping.locator("[data-campaign-name]")).toContainText(`Shopping · ${shop.name} · FR · number ${created.id}`);
    await expect(shopping.locator("[data-campaign-feed]")).toContainText("« FR »");
    await expect(shopping.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "paused");
    await expect(shopping.locator("[data-campaign-settling]")).toHaveCount(0);
    await shopping.getByRole("button", { name: "Set it running" }).click();
    await expect(page.getByRole("status")).toContainText("Google Ads is being told to run the campaign.");
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(shopping.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "live", {
      timeout: 30_000,
    });
    expect(created.status).toBe("ENABLED");
    await expect(shopping.locator("[data-campaign-settling]")).toContainText("Leave it as it is for its first 21 days");
    await expect(shopping.getByRole("button", { name: "Set it running" })).toHaveCount(0);

    // The campaign on the shop's name waits for the shop's address.
    const brand = page.locator("[data-campaign=brand]");
    await expect(brand.locator("[data-campaign-check=address]")).toHaveAttribute("data-met", "false");

    // The shop opens Germany: a country more on the page, with no campaign.
    const countries = page.locator("[data-campaign-countries]");
    await expect(countries.locator("[data-campaign-country]")).toHaveCount(1);
    await expect(countries.locator("[data-campaign-country=FR]")).toContainText("1 campaign");
    await addShippingMethod(page, shop.slug, "Paket", "6,90", "Germany DE");
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(countries.locator("[data-campaign-country=DE]")).toContainText("no campaign");
    await countries.locator("[data-campaign-country=DE]").click();
    await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/ads/campaigns\\?country=DE$`));
    await expect(shopping).toHaveAttribute("data-country", "DE");
    await expect(check("country")).toHaveAttribute("data-met", "true");

    // Germany's campaign waits for Germany's own path: the language, what
    // the catalog says in it, and a member's word where timada cannot know.
    await expect(check("country_path")).toHaveAttribute("data-met", "false");
    await expect(check("country_path")).toContainText("The storefront speaks the country's language");
    await expect(form).toHaveCount(0);
    await page.goto(`/t/${shop.slug}/launch`);
    await page.locator("[data-launch-countries] [data-launch-country=DE]").click();
    await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/launch\\?country=DE$`));
    await expect(page.getByRole("heading", { name: "Opening Germany" })).toBeVisible();
    const step = (key: string) => page.locator(`[data-launch-step=${key}]`);
    const found = (key: string) => step(key).locator("[data-launch-detail]");
    await expect(page.locator("[data-launch-step]")).toHaveCount(17);
    await expect(found("study")).toContainText("No study of Germany is linked to the shop");
    await expect(found("language")).toHaveText("The shop has not said which languages its storefront is read in.");
    await expect(step("shipping")).toHaveAttribute("data-launch-state", "done");
    await expect(found("shipping")).toHaveText("« Paket »: 6.90 €.");
    await expect(step("currency")).toHaveAttribute("data-launch-state", "done");
    await expect(found("country_payments")).toHaveText("The shop takes no payments yet.");
    // The shop's own path is a click away, and says nothing of Germany.
    await page.locator("[data-launch-countries] [data-launch-country='']").click();
    await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/launch$`));
    await expect(page.locator("[data-launch-step]")).toHaveCount(21);

    // The storefront read in German, and the catalog worded in it.
    await page.goto(`/t/${shop.slug}/languages`);
    const languages = page.locator("form[data-shop-languages]");
    await languages.getByLabel("Main language").selectOption("fr");
    await languages.getByRole("checkbox", { name: "German" }).check();
    await languages.getByRole("button", { name: "Save the languages" }).click();
    await expect(page.getByRole("status")).toContainText("Languages saved");
    await page.goto(`/t/${shop.slug}/launch?country=DE`);
    await expect(found("language")).toHaveText("Germany is shown the storefront in German.");
    await expect(found("products_translated")).toHaveText(
      "Published products that say nothing in German yet: Arbre a chat.",
    );
    await expect(found("categories_translated")).toHaveText(
      "Categories that say nothing in German yet: Arbres a chat.",
    );
    await expect(found("pages_translated")).toHaveText("Still to write in German: Mentions légales.");
    await expect(found("country_legal")).toHaveText("Still to write in German: Mentions légales.");
    // The mails follow the storefront's languages: German's shoppers are
    // mailed in German, and no page warns.
    await expect(found("mails_language")).toHaveText("The shop's mails go out in German.");
    await page.goto(`/t/${shop.slug}/languages`);
    await expect(page.locator("[data-languages-not-mailed]")).toHaveCount(0);
    // Until the shop saves a list of its own for its mails: French alone
    // leaves German out, and Germany's path says which language its
    // shoppers are mailed in.
    const mails = page.locator("[data-mail-languages]");
    await expect(async () => {
      await page.goto(`/t/${shop.slug}/mail?tab=mails`);
      await expect(mails.getByLabel("Default language")).toHaveValue("fr", { timeout: 1_000 });
    }).toPass({ timeout: 15_000 });
    await expect(mails.getByRole("checkbox", { name: "German" })).toBeChecked();
    await mails.getByRole("checkbox", { name: "German" }).uncheck();
    await mails.getByRole("button", { name: "Save languages" }).click();
    await expect(page.getByRole("status")).toContainText("your mails go out in these languages");
    await expect(page.locator("[data-mail-not-mailed]")).toContainText(
      "Shoppers who read German are mailed in French",
    );
    await page.goto(`/t/${shop.slug}/languages`);
    await expect(page.locator("[data-languages-not-mailed]")).toContainText(
      "Shoppers who read German are mailed in French",
    );
    await page.goto(`/t/${shop.slug}/launch?country=DE`);
    await expect(found("mails_language")).toContainText("The shop does not mail in German");
    await page.goto(`/t/${shop.slug}/mail?tab=mails`);
    await mails.getByRole("checkbox", { name: "German" }).check();
    await mails.getByRole("button", { name: "Save languages" }).click();
    await expect(page.getByRole("status")).toContainText("your mails go out in these languages");
    await expect(page.locator("[data-mail-not-mailed]")).toHaveCount(0);
    await page.goto(`/t/${shop.slug}/launch?country=DE`);
    await expect(found("mails_language")).toHaveText("The shop's mails go out in German.");
    const inGerman = page.locator("[data-translation=de]");
    await page.goto(`${productUrl}?tab=translations`);
    await inGerman.getByLabel("Translated name").fill("Kratzbaum");
    await inGerman.getByRole("button", { name: "Save translation" }).click();
    await expect(page.getByRole("status")).toContainText("Translation saved");
    await page.goto(`/t/${shop.slug}/categories/${categoryId}/translations`);
    await inGerman.getByLabel("Translated name").fill("Kratzbäume");
    await inGerman.getByRole("button", { name: "Save translation" }).click();
    await expect(page.getByRole("status")).toContainText("Translation saved");
    await page.goto(`${legalUrl}/translations`);
    await inGerman.getByLabel("Translated title", { exact: true }).fill("Impressum");
    await inGerman.getByLabel("Translated content (Markdown)").fill("Acme, Musterstraße 1, Berlin.");
    await inGerman.getByRole("button", { name: "Save translation" }).click();
    await expect(page.getByRole("status")).toContainText("Translation saved");
    // The shop takes payments (stripe.ts answers for Stripe).
    const stripe = new FakeStripe();
    await stripe.start();
    try {
      await connectStripe(page, shop.slug);
    } finally {
      await stripe.stop();
    }
    // The catalog's translations are read a moment behind.
    await expect(async () => {
      await page.goto(`/t/${shop.slug}/launch?country=DE`);
      for (const key of ["products_translated", "categories_translated", "pages_translated"]) {
        await expect(step(key)).toHaveAttribute("data-launch-state", "done", { timeout: 1_000 });
      }
    }).toPass({ timeout: 30_000 });
    // Three of what is left are a member's word, each kept for Germany
    // alone. The company is not registered with the One-Stop Shop: the path
    // says what that means for a sale to Germany.
    await expect(found("country_vat")).toContainText("not registered with the One-Stop Shop");
    await expect(found("country_payments")).toContainText("Shoppers in Germany expect Klarna, PayPal.");
    // Merchant Center accepts the product in France, and lists nothing for
    // Germany: no member's word makes up for it.
    await expect(found("country_feed")).toContainText(
      "Merchant Center lists no product for Germany. Add the feed « de-de »",
    );
    await expect(step("country_feed").getByRole("button", { name: "I checked: it holds" })).toHaveCount(0);
    await expect(page.locator("[data-launch-waits]")).toHaveAttribute("data-launch-waits", "5");
    for (const key of ["country_payments", "country_vat", "country_legal"]) {
      await page.goto(`/t/${shop.slug}/launch?country=DE`);
      await step(key).getByRole("button", { name: "I checked: it holds" }).click({ timeout: 15_000 });
      await expect(page.getByRole("status")).toContainText("Noted: it holds.");
      await expect(page).toHaveURL(/country=DE/);
      await expect(step(key)).toHaveAttribute("data-launch-state", "done");
    }
    // Germany's feed is added in Merchant Center and its product accepted
    // there: read again, the step holds by itself.
    google.merchantProducts = [
      { offerId: productId, ads: "approved", listings: "approved", countries: ["FR", "DE"] },
    ];
    await page.goto(`/t/${shop.slug}/merchant-center`);
    await page.getByRole("button", { name: "Read now" }).click();
    await expect(page.getByRole("status")).toContainText("Merchant Center read: 1 products.");
    await expect(async () => {
      await page.goto(`/t/${shop.slug}/launch?country=DE`);
      await expect(step("country_feed")).toHaveAttribute("data-launch-state", "done", { timeout: 1_000 });
    }).toPass({ timeout: 30_000 });
    await expect(found("country_feed")).toHaveText("Every product is accepted for Shopping ads in Germany.");
    // Last, the market as a shopper in Germany finds it. A storefront that
    // answers nothing at the German addresses the feed names is told, one
    // address at a time.
    await expect(page.locator("[data-launch-waits]")).toHaveAttribute("data-launch-waits", "1");
    await expect(found("market_check")).toContainText("Not checked yet.");
    let speaksGerman = false;
    const asked: string[] = [];
    const storefront = createServer((request, response) => {
      asked.push(request.url ?? "");
      response.statusCode = speaksGerman ? 200 : 404;
      response.end(speaksGerman ? '<script type="application/ld+json">{"offers":{"priceCurrency":"EUR"}}</script>' : "");
    });
    await new Promise<void>((resolve) => storefront.listen(0, "127.0.0.1", resolve));
    try {
      const port = (storefront.address() as AddressInfo).port;
      await page.goto(`/t/${shop.slug}/api-keys`);
      await page.getByLabel("Where shoppers find the shop").fill(`http://127.0.0.1:${port}`);
      await page.getByRole("button", { name: "Save address" }).click();
      await page.goto(`/t/${shop.slug}/launch?country=DE`);
      await step("market_check").getByRole("button", { name: "Check the market" }).click();
      await expect(page.getByRole("status")).toContainText("The market is being checked.");
      // The page follows the check: what was found shows without a load.
      await expect(found("market_check")).toContainText("2 of 2 addresses do not answer", { timeout: 30_000 });
      await expect(found("market_check")).toContainText("/de/kratzbaume/kratzbaum?country=DE (404)");
      await expect(step("market_check")).toHaveAttribute("data-launch-state", "todo");
      expect(asked.sort()).toEqual(["/de/kratzbaume", "/de/kratzbaume/kratzbaum?country=DE"]);
      // A member may pass over what the check found: the step holds, says
      // who said so, and no longer holds the campaign back (#1098).
      await step("market_check").getByRole("button", { name: "Go on as it is" }).click();
      await expect(step("market_check")).toHaveAttribute("data-launch-state", "done");
      await expect(found("market_check")).toContainText("A member said the campaign goes on as it is");
      await expect(step("market_check").locator("[data-launch-word]")).toBeVisible();
      await expect(page.locator("[data-launch-waits]")).toHaveCount(0);
      // Released in German, the storefront answers: checked again, it holds.
      speaksGerman = true;
      await step("market_check").getByRole("button", { name: "Check the market" }).click();
      await expect(page.getByRole("status")).toContainText("The market is being checked.");
      await expect(step("market_check")).toHaveAttribute("data-launch-state", "done", { timeout: 30_000 });
      await expect(found("market_check")).toContainText("All 2 addresses answer");
      await expect(found("market_check")).toContainText("Every price and delivery is in EUR.");
      // Their word was on the check before: this one holds by itself.
      await expect(step("market_check").locator("[data-launch-word]")).toHaveCount(0);
      await expect(step("market_check").getByRole("button", { name: "Check the market again" })).toBeVisible();
    } finally {
      storefront.close();
    }
    await expect(page.locator("[data-launch-waits]")).toHaveCount(0);
    await page.goto(`/t/${shop.slug}/ads/campaigns?country=DE`);
    await expect(check("country_path")).toHaveAttribute("data-met", "true", { timeout: 30_000 });
    await expect(form.getByLabel("Campaign name")).toHaveValue(`Shopping · ${shop.name} · DE`);
    await expect(form.getByLabel("Feed label")).toHaveValue("DE");

    // Germany's own campaign, with its own budget, for Germany's feed.
    await form.getByLabel("Daily budget").fill("5");
    await form.getByRole("button", { name: "Prepare the campaign" }).click();
    await expect(page.getByRole("status")).toContainText("The campaign is prepared.");
    const germanProposal = page.url().split("?")[0];
    await expect(page.getByText("Shopping campaign · DE").first()).toBeVisible();
    await expect(answer.getByLabel("Country")).toHaveValue("DE");
    await page.getByRole("button", { name: "Approve" }).click();
    await expect(page.getByRole("status")).toContainText("Approved");
    await page.goto(germanProposal);
    await expect(page.locator("[data-proposal-status]")).toHaveAttribute("data-proposal-status", "applied", {
      timeout: 30_000,
    });
    expect(google.adsCampaigns).toHaveLength(2);
    const german = google.adsCampaigns[1];
    expect(german.name).toBe(`Shopping · ${shop.name} · DE`);
    const germanOperations = google.adsMutations.at(-1)!;
    expect(germanOperations.find((o) => o.campaignOperation)!.campaignOperation.create.shoppingSetting.feedLabel).toBe("DE");
    expect(placesOf(germanOperations)).toEqual(["geoTargetConstants/2276"]);
    expect(
      germanOperations.find((o) => o.campaignBudgetOperation)!.campaignBudgetOperation.create.amountMicros,
    ).toBe("5000000");

    // Each country says its own: Germany's is paused, France's runs.
    await page.goto(`/t/${shop.slug}/ads/campaigns?country=DE`);
    await expect(shopping.locator("[data-campaign-name]")).toContainText(`· DE · number ${german.id}`);
    await expect(shopping.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "paused");
    await expect(countries.locator("[data-campaign-country=DE]")).toContainText("1 campaign");
    await shopping.getByRole("button", { name: "Set it running" }).click();
    await expect(page).toHaveURL(/country=DE/);
    await page.goto(`/t/${shop.slug}/ads/campaigns?country=DE`);
    await expect(shopping.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "live", {
      timeout: 30_000,
    });
    expect(german.status).toBe("ENABLED");

    // Germany's checkpoints are counted from its own campaign: three, the
    // shop's target left on the shop's page. They are judged on the shop's
    // thresholds, since Germany said none of its own.
    await page.goto(`/t/${shop.slug}/checkpoints`);
    await page.locator("[data-checkpoint-countries] [data-checkpoint-country=DE]").click();
    await expect(page).toHaveURL(new RegExp(`/t/${shop.slug}/checkpoints\\?country=DE$`));
    await expect(page.getByRole("heading", { name: "Checkpoints in Germany" })).toBeVisible();
    await expect(page.locator("[data-checkpoint]")).toHaveCount(3);
    await expect(page.locator("[data-checkpoint='21']")).toHaveAttribute("data-checkpoint-state", "ahead");
    await expect(page.locator("[data-target]")).toHaveCount(0);
    await expect(page.locator("[data-checkpoint-thresholds]")).toHaveAttribute("data-checkpoint-thresholds", "0");
    await page.goto(`/t/${shop.slug}/ads/campaigns?country=DE`);

    // Germany is paused alone: France's campaign runs on.
    await shopping.getByRole("button", { name: "Pause it" }).click();
    await expect(page.getByRole("status")).toContainText("Google Ads is being told to pause the campaign.");
    await page.goto(`/t/${shop.slug}/ads/campaigns?country=DE`);
    await expect(shopping.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "paused", {
      timeout: 30_000,
    });
    await expect(shopping.locator("[data-campaign-held-paused]")).toContainText("Paused from the campaigns page.");
    expect(german.status).toBe("PAUSED");
    expect(created.status).toBe("ENABLED");
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(shopping).toHaveAttribute("data-country", "FR");
    await expect(shopping.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "live");

    // France's Shopping campaign runs: a Demand Gen campaign may come
    // beside it, once the shop has a logo large enough to sign its ad.
    const demand = page.locator("[data-campaign=demand]");
    const waits = (key: string) => demand.locator(`[data-campaign-check=${key}]`);
    for (const key of ["shopping", "products", "label", "address", "language"]) {
      await expect(waits(key)).toHaveAttribute("data-met", "true");
    }
    await expect(waits("logo")).toHaveAttribute("data-met", "false");
    await expect(waits("logo")).toContainText("Give the shop a logo");
    await expect(demand.locator("[data-campaign-form]")).toHaveCount(0);
    // Germany's is paused: its Demand Gen campaign waits for it.
    await page.goto(`/t/${shop.slug}/ads/campaigns?country=DE`);
    await expect(waits("shopping")).toHaveAttribute("data-met", "false");
    await expect(waits("shopping")).toContainText("Create DE's Shopping campaign and set it running first");
    const giveLogo = async (picture: Buffer) => {
      await page.goto(`/t/${shop.slug}/mail?tab=look`);
      await page
        .locator("[data-mail-branding]")
        .getByLabel(/^(Logo|Replace the logo)$/)
        .setInputFiles({ name: "logo.png", mimeType: "image/png", buffer: picture });
      await page.getByRole("button", { name: "Save the look" }).click();
      await expect(page.getByRole("status")).toContainText("all your mails carry this look");
      await page.goto(`/t/${shop.slug}/ads/campaigns`);
    };
    await giveLogo(PNG);
    await expect(waits("logo")).toContainText("smaller than 128 pixels");
    await giveLogo(png(240, 90));
    await expect(waits("logo")).toHaveAttribute("data-met", "true");
    const demandForm = demand.locator("[data-campaign-form]");
    await expect(demandForm.getByLabel("Campaign name")).toHaveValue(`Demand Gen · ${shop.name} · FR`);
    await expect(demandForm.getByLabel("Daily budget")).toHaveValue("20.00");
    await expect(demandForm.getByLabel("Feed label")).toHaveValue("FR");
    await expect(demandForm.getByLabel("Language")).toHaveValue("fr");
    await expect(demandForm.getByLabel("Headline")).toHaveValue("Découvrez notre sélection");
    // No bid to give: Google sets it.
    await expect(demandForm.getByLabel("Starting bid")).toHaveCount(0);
    // An ad's line has its length.
    await demandForm.getByLabel("Headline").fill("x".repeat(41));
    await demandForm.getByRole("button", { name: "Prepare the campaign" }).click();
    await expect(page.getByRole("alert")).toContainText("one headline of 40 characters at most");
    await demandForm.getByLabel("Headline").fill("Tout pour votre chat");
    await demandForm.getByRole("button", { name: "Prepare the campaign" }).click();
    await expect(page.getByRole("status")).toContainText("The campaign is prepared.");
    const demandProposal = page.url().split("?")[0];
    await expect(page.getByText("Demand Gen campaign · FR").first()).toBeVisible();
    const sent = google.adsMutations.length;
    await page.getByRole("button", { name: "Approve" }).click();
    await expect(page.getByRole("status")).toContainText("Approved");
    await page.goto(demandProposal);
    await expect(page.locator("[data-proposal-status]")).toHaveAttribute("data-proposal-status", "applied", {
      timeout: 30_000,
    });
    expect(google.adsMutations).toHaveLength(sent + 1);
    expect(google.adsCampaigns).toHaveLength(3);
    expect(google.adsCampaigns[2].status).toBe("PAUSED");
    const demandOperations = google.adsMutations.at(-1)!;
    const demandCampaign = demandOperations.find((o) => o.campaignOperation)!.campaignOperation.create;
    expect(demandCampaign.advertisingChannelType).toBe("DEMAND_GEN");
    expect(demandCampaign.maximizeConversions).toEqual({});
    expect(demandCampaign.shoppingSetting).toEqual({ merchantId: "5550001", feedLabel: "FR" });
    // France, and the people there who read French, said on the ad group.
    expect(placesOf(demandOperations)).toEqual([]);
    const said = demandOperations.filter((o) => o.adGroupCriterionOperation).map((o) => o.adGroupCriterionOperation.create);
    expect(said.find((c) => c.location).location.geoTargetConstant).toBe("geoTargetConstants/2250");
    expect(said.find((c) => c.language).language.languageConstant).toBe("languageConstants/1002");
    // The feed's products, but the ones kept out of ads.
    expect(said.find((c) => c.negative).listingGroup.caseValue.productCustomAttribute).toEqual({
      index: "INDEX3",
      value: "no_ads",
    });
    // The logo goes up with it, set on a square.
    const asset = demandOperations.find((o) => o.assetOperation)!.assetOperation.create;
    const logo = Buffer.from(asset.imageAsset.data, "base64");
    expect(logo.subarray(1, 4).toString()).toBe("PNG");
    expect([logo.readUInt32BE(16), logo.readUInt32BE(20)]).toEqual([240, 240]);
    const ad = demandOperations.find((o) => o.adGroupAdOperation)!.adGroupAdOperation.create.ad;
    expect(ad.demandGenProductAd.headline).toEqual({ text: "Tout pour votre chat" });
    expect(ad.demandGenProductAd.businessName).toEqual({ text: shop.name.slice(0, 25) });
    expect(ad.demandGenProductAd.logoImage).toEqual({ asset: asset.resourceName });
    // The page says what Google Ads holds, and counts it with France's.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(demand.locator("[data-campaign-name]")).toContainText(`Demand Gen · ${shop.name} · FR`);
    await expect(demand.locator("[data-campaign-feed]")).toContainText("« FR »");
    await expect(demand.locator("[data-campaign-status]")).toHaveAttribute("data-campaign-status", "paused");
    await expect(countries.locator("[data-campaign-country=FR]")).toContainText("2 campaigns");

    // The campaign keeps where its ad leads: the shop's address, as France
    // had no address of its own the day it was made.
    const ledTo = ad.finalUrls[0] as string;
    await expect(demand.locator("[data-campaign-address]")).toContainText(ledTo);
    await expect(demand.locator("[data-campaign-address-elsewhere]")).toHaveCount(0);
    expect(google.adsCampaigns[2].ads).toEqual([{ resourceName: expect.any(String), finalUrl: ledTo }]);
    // France gets an address of its own (#1209): the page says the ad
    // leads elsewhere than the shop would send it today.
    await page.goto(`/t/${shop.slug}/languages`);
    const languageForm = page.locator("form[data-shop-languages]");
    await languageForm.getByLabel("Add a language").selectOption("fr");
    await languageForm.getByLabel("as read in").selectOption("FR");
    await languageForm.getByRole("button", { name: "Save the languages" }).click();
    await expect(page.getByRole("status")).toContainText("Languages saved");
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    const elsewhere = demand.locator("[data-campaign-address-elsewhere]");
    const own = `${ledTo.split("?")[0].replace(/\/$/, "")}/fr-fr`;
    await expect(elsewhere).toContainText(`Its ad leads to ${ledTo}`);
    await expect(elsewhere.locator("[data-campaign-address-today]")).toHaveText(own);
    // The change is a proposal, which says Google looks at the ad again.
    const beforeChange = google.adsMutations.length;
    await elsewhere.getByRole("button", { name: "Prepare the change" }).click();
    await expect(page.getByRole("status")).toContainText("The change is prepared.");
    const addressProposal = page.url().split("?")[0];
    await expect(page.locator("[data-proposal-warning]")).toContainText("sends it back to Google's review");
    expect(google.adsMutations).toHaveLength(beforeChange);
    // While it waits, the page offers no second one.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(elsewhere.locator("[data-campaign-address-waiting]")).toContainText("waits for an answer");
    await expect(elsewhere.getByRole("button", { name: "Prepare the change" })).toHaveCount(0);
    await page.goto(addressProposal);
    await page.getByRole("button", { name: "Approve" }).click();
    await expect(page.getByRole("status")).toContainText("Approved");
    await page.goto(addressProposal);
    await expect(page.locator("[data-proposal-status]")).toHaveAttribute("data-proposal-status", "applied", {
      timeout: 30_000,
    });
    // The ad's final URL is changed at Google Ads, and nothing else.
    expect(google.adsMutations).toHaveLength(beforeChange + 1);
    const led = google.adsMutations.at(-1)!;
    expect(led).toHaveLength(1);
    expect(led[0].adOperation.updateMask).toBe("final_urls");
    expect(led[0].adOperation.update.finalUrls).toEqual([own]);
    expect(google.adsCampaigns[2].ads[0].finalUrl).toBe(own);
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(demand.locator("[data-campaign-address]")).toContainText(own);
    await expect(elsewhere).toHaveCount(0);
  } finally {
    await google.stop();
  }
});

/// A PNG of `width` × `height` in one colour.
function png(width: number, height: number): Buffer {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const head = Buffer.alloc(4);
    head.writeUInt32BE(data.length);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([head, body, sum]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  // Eight bits a channel, red green blue.
  header.set([8, 2, 0, 0, 0], 8);
  const row = Buffer.concat([Buffer.from([0]), Buffer.alloc(width * 3, 0x80)]);
  const rows = Buffer.concat(Array.from({ length: height }, () => row));
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

test("a campaign Google Ads refuses says why on its proposal", async ({ page }) => {
  const google = new FakeGoogle();
  await google.start();
  try {
    await registerWithEmail(page, uniqueEmail("refused"));
    const shop = uniqueTenant("Refused");
    await createTenant(page, shop.name);
    google.adsAccounts = [{ id: "1111111111", name: "Acme", currency: "EUR", timeZone: "UTC" }];
    google.adsRefusesCampaigns = true;

    await page.goto(`/t/${shop.slug}/google`);
    await page.getByRole("button", { name: "Connect a Google account" }).click();
    await expect(page.getByRole("status")).toContainText("Google account connected.");
    await page
      .getByRole("group", { name: "The Google Ads accounts this Google account reaches" })
      .getByRole("radio", { name: /111-111-1111/ })
      .check();
    await page.getByRole("button", { name: "Save the Google Ads account" }).click();
    await expect(page.getByRole("status")).toContainText("Google Ads account saved.");
    await page.goto(`/t/${shop.slug}/google-tag`);
    const tag = page.locator("[data-google-tag]");
    await tag.getByLabel("Google Ads conversion ID").fill("AW-123456789");
    await tag.getByLabel("Label of the sale conversion").fill("SaLe_1");
    await tag.getByRole("button", { name: "Save the tag" }).click();
    await expect(page.getByRole("status")).toContainText("Tag saved");
    await page.goto(`/t/${shop.slug}/api-keys`);
    await page.getByLabel("Where shoppers find the shop").fill("https://refused.example");
    await page.getByRole("button", { name: "Save address" }).click();
    // A campaign shows where the shop delivers.
    await addShippingMethod(page, shop.slug, "Colis suivi", "4,90", "France FR");

    // The campaign on the shop's name, as it comes.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    const brand = page.locator("[data-campaign=brand]");
    const form = brand.locator("[data-campaign-form]");
    await expect(form.getByLabel("Language")).toHaveValue("fr");
    await expect(form.getByLabel("Headlines")).toHaveValue(/Boutique officielle/);
    await form.getByRole("button", { name: "Prepare the campaign" }).click();
    await expect(page.getByRole("status")).toContainText("The campaign is prepared.");
    const proposalUrl = page.url().split("?")[0];
    await page.getByRole("button", { name: "Approve" }).click();
    await page.goto(proposalUrl);
    await expect(page.locator("[data-proposal-status]")).toHaveAttribute("data-proposal-status", "failed", {
      timeout: 30_000,
    });
    await expect(page.locator("[data-proposal-outcome]")).toContainText(
      "Google Ads refused it: Merchant ID is either not found or not linked to the Google Ads customer.",
    );
    expect(google.adsCampaigns).toHaveLength(0);

    // Nothing was created: the page offers the form again.
    await page.goto(`/t/${shop.slug}/ads/campaigns`);
    await expect(form).toBeVisible({ timeout: 15_000 });
  } finally {
    await google.stop();
  }
});
