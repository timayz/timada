import { expect, test, type Page } from "@playwright/test";
import { mailTo, registerWithEmail, uniqueEmail } from "./email";
import { createTenant, uniqueTenant } from "./tenants";

// A shop words its own mails: the sign-in code here, sent through the
// platform's server and read back from the development mailbox.

import { PNG } from "./storefront";

// A storefront key for the shop, and a way to ask it for a shopper's
// sign-in code, in the shopper's language when one is given.
async function codeAsker(page: Page, slug: string): Promise<(email: string, language?: string) => Promise<void>> {
  await page.goto(`/t/${slug}/api-keys`);
  await page.getByLabel("Label").fill("Mail storefront");
  await page.getByRole("checkbox", { name: "store:checkout" }).first().check();
  await page.getByRole("button", { name: "Create key" }).click();
  const token = (await page.locator("[data-api-key-token]").textContent())?.trim() ?? "";
  expect(token).toMatch(/^tk_/);
  return async (email: string, language?: string) => {
    const response = await page.request.post("/store/shoppers/code", {
      headers: { Authorization: `Bearer ${token}` },
      form: language ? { email, language } : { email },
    });
    expect(response.status()).toBe(202);
  };
}

test("a shop words its sign-in code mail its own way, and back", async ({ page }) => {
  const merchant = uniqueEmail("merchant");
  await registerWithEmail(page, merchant);
  const { name, slug } = uniqueTenant("Worded Shop");
  await createTenant(page, name);

  await page.goto(`/t/${slug}/mail?tab=mails`);
  const row = page.locator('[data-mail-template="shopper_code"]');
  await expect(row).toContainText("Built-in wording");
  await row.getByRole("link", { name: "Sign-in code" }).click();
  await expect(page.getByRole("heading", { name: "Sign-in code" })).toBeVisible();
  // The shop never picked its languages: it mails in English.
  await expect(page.locator('[data-mail-language="en"]')).toBeVisible();
  await expect(page.getByLabel("Subject")).toHaveValue("Your sign-in code for {{ shop.name }}");
  await expect(page.locator("[data-preview-subject]")).toHaveText(`Your sign-in code for ${name}`);
  await expect(page.locator("[data-template-variables]")).toContainText("{{ code }}");

  // An unknown variable is refused, and the draft is kept.
  await page.getByLabel("Subject").fill("Code {{ nope }}");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.locator("[data-template-error]")).toContainText("no variable {{ nope }}");
  await expect(page.getByLabel("Subject")).toHaveValue("Code {{ nope }}");

  // So is a script.
  await page.getByLabel("Subject").fill("Your {{ shop.name }} code");
  await page.getByLabel("Body (HTML)").fill("<p>{{ code }}</p><script>alert(1)</script>");
  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.locator("[data-template-error]")).toContainText("<script>");

  await page
    .getByLabel("Body (HTML)")
    .fill("<!doctype html><html><body><p>Hello from {{ shop.name }}: <b>{{ code }}</b></p></body></html>");
  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.locator("[data-preview-subject]")).toHaveText(`Your ${name} code`);
  await expect(page.frameLocator("iframe").getByText(`Hello from ${name}`)).toBeVisible();
  await expect(page.locator("[data-preview-text]")).toHaveText("Derived from the HTML.");

  // A plain-text version is checked like the HTML.
  await page.getByLabel("Plain-text version").fill("Code {{ order.reference }}");
  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.locator("[data-template-error]")).toContainText("Plain text: this mail has no variable");
  await page.getByLabel("Plain-text version").fill("Plain hello from {{ shop.name }}: {{ code }}");
  await page.getByRole("button", { name: "Preview" }).click();
  await expect(page.locator("[data-preview-text]")).toContainText(`Plain hello from ${name}: `);

  await page.getByRole("button", { name: "Send me a test" }).click();
  await expect(page.getByRole("status")).toContainText(`Test mail sent to ${merchant}`);
  const test_mail = await mailTo(page.request, merchant, `[Test] Your ${name} code`);
  expect(test_mail.html).toContain("Hello from");
  expect(test_mail.text).toContain(`Plain hello from ${name}`);

  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("status")).toContainText("Saved");
  await expect(page.locator("[data-template-history]")).toContainText("Saved by");

  const askCode = await codeAsker(page, slug);

  const first = uniqueEmail("shopper");
  await askCode(first);
  const worded = await mailTo(page.request, first, `Your ${name} code`);
  expect(worded.html).toContain(`Hello from ${name}`);
  expect(worded.html).toMatch(/<b>\d{6}<\/b>/);
  expect(worded.text).toMatch(new RegExp(`Plain hello from ${name}: \\d{6}`));

  await page.goto(`/t/${slug}/mail?tab=mails`);
  await expect(row).toContainText("Edited by");
  await row.getByRole("link", { name: "Sign-in code" }).click();
  await page.getByRole("button", { name: "Back to the built-in wording" }).click();
  await expect(page.getByRole("status")).toContainText("built-in wording again");
  await expect(page.getByLabel("Subject")).toHaveValue("Your sign-in code for {{ shop.name }}");

  const second = uniqueEmail("shopper");
  await askCode(second);
  await mailTo(page.request, second, `Your sign-in code for ${name}`);
});

test("a shop words a mail per language and falls back to its default", async ({ page }) => {
  const merchant = uniqueEmail("merchant");
  await registerWithEmail(page, merchant);
  const { name, slug } = uniqueTenant("Polyglot Shop");
  await createTenant(page, name);
  const askCode = await codeAsker(page, slug);

  // English by default, French too.
  await page.goto(`/t/${slug}/mail?tab=mails`);
  const row = page.locator('[data-mail-template="shopper_code"]');
  await expect(row.locator("[data-language]")).toHaveCount(1);
  const languages = page.locator("[data-mail-languages]");
  await expect(languages.getByLabel("Default language")).toHaveValue("en");
  await languages.getByRole("checkbox", { name: "French" }).check();
  await languages.getByRole("button", { name: "Save languages" }).click();
  await expect(page.getByRole("status")).toContainText("your mails go out in these languages");
  await expect(row.locator("[data-language]")).toHaveCount(2);
  await expect(row.locator('[data-language="fr"]')).toContainText("Built-in wording");

  // The French wording of the sign-in code.
  await row.locator('[data-language="fr"]').getByRole("link", { name: "French" }).click();
  await expect(page.locator('[data-mail-language="fr"]')).toBeVisible();
  await expect(page.getByRole("heading", { name: "Sign-in code · French" })).toBeVisible();
  await page.getByLabel("Subject").fill("Votre code {{ shop.name }}");
  await page.getByLabel("Body (HTML)").fill("<p>Bonjour, votre code : <b>{{ code }}</b></p>");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("status")).toContainText("Saved");
  // The same mail in English is a link away, still built-in.
  await page.getByRole("navigation", { name: "Languages" }).getByRole("link", { name: "English" }).click();
  await expect(page.locator('[data-mail-language="en"]')).toBeVisible();
  await expect(page.getByLabel("Subject")).toHaveValue("Your sign-in code for {{ shop.name }}");
  await page.goto(`/t/${slug}/mail?tab=mails`);
  await expect(row.locator('[data-language="fr"]')).toContainText("Edited by");
  await expect(row.locator('[data-language="en"]')).toContainText("Built-in wording");

  // A French speaker gets it; a German speaker, and one whose language is
  // unknown, get the default (built-in English here).
  const french = uniqueEmail("shopper");
  await askCode(french, "fr-FR,fr;q=0.9,en;q=0.8");
  const bonjour = await mailTo(page.request, french, `Votre code ${name}`);
  expect(bonjour.html).toMatch(/Bonjour, votre code : <b>\d{6}<\/b>/);
  const german = uniqueEmail("shopper");
  await askCode(german, "de");
  await mailTo(page.request, german, `Your sign-in code for ${name}`);
  const unknown = uniqueEmail("shopper");
  await askCode(unknown);
  await mailTo(page.request, unknown, `Your sign-in code for ${name}`);

  // A language the shop does not mail in has no editor.
  const response = await page.request.get(`/t/${slug}/mail/templates/shopper_code/de`);
  expect(response.status()).toBe(404);

  // French dropped: its wording is kept, out of use.
  await page.goto(`/t/${slug}/mail?tab=mails`);
  await languages.getByRole("checkbox", { name: "French" }).uncheck();
  await languages.getByRole("button", { name: "Save languages" }).click();
  await expect(page.getByRole("status")).toContainText("your mails go out in these languages");
  await expect(row.locator("[data-language]")).toHaveCount(1);
  const later = uniqueEmail("shopper");
  await askCode(later, "fr");
  await mailTo(page.request, later, `Your sign-in code for ${name}`);
  await languages.getByRole("checkbox", { name: "French" }).check();
  await languages.getByRole("button", { name: "Save languages" }).click();
  await expect(row.locator('[data-language="fr"]')).toContainText("Edited by");

  // Worded in the default language alone, a mail still goes out built-in
  // to the readers of a language this build words: French readers get the
  // built-in French, not the merchant's English.
  await page.goto(`/t/${slug}/mail/templates/shopper_code/fr`);
  await expect(page.locator("[data-mail-goes-out]")).toHaveText("In French it goes out in your wording.");
  await page.getByRole("button", { name: "Back to the built-in wording" }).click();
  await expect(page.getByRole("status")).toContainText("built-in wording again");
  await expect(page.locator("[data-mail-goes-out]")).toHaveText("In French it goes out in the built-in wording.");
  await page.goto(`/t/${slug}/mail/templates/shopper_code/en`);
  await page.getByLabel("Subject").fill("Code for {{ shop.name }}");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("status")).toContainText("Saved");
  await page.goto(`/t/${slug}/mail/templates/shopper_code/fr`);
  await expect(page.locator("[data-mail-goes-out]")).toHaveText("In French it goes out in the built-in wording.");
  const reader = uniqueEmail("shopper");
  await askCode(reader, "fr");
  await mailTo(page.request, reader, `Votre code de connexion à ${name}`);

  // A language the build has no wording for: the merchant's English goes
  // out before the built-in English, and the list and the editor say so.
  await page.goto(`/t/${slug}/mail?tab=mails`);
  await expect(row.locator('[data-language="fr"]')).toContainText("Built-in wording");
  await expect(row.locator('[data-language="fr"]')).not.toContainText("English");
  await languages.getByRole("checkbox", { name: "Portuguese" }).check();
  await languages.getByRole("button", { name: "Save languages" }).click();
  await expect(page.getByRole("status")).toContainText("your mails go out in these languages");
  await expect(row.locator('[data-language="pt"]')).toContainText(
    "Your English wording goes out: none is written in this language",
  );
  await page.goto(`/t/${slug}/mail/templates/shopper_code/pt`);
  await expect(page.locator("[data-mail-goes-out]")).toContainText("it goes out in the wording you wrote in English");
  const lisbon = uniqueEmail("shopper");
  await askCode(lisbon, "pt");
  await mailTo(page.request, lisbon, `Code for ${name}`);
});

test("a shop's mails follow its storefront's languages until it picks their own", async ({ page }) => {
  const merchant = uniqueEmail("merchant");
  await registerWithEmail(page, merchant);
  const { name, slug } = uniqueTenant("Following Shop");
  await createTenant(page, name);
  const askCode = await codeAsker(page, slug);

  // The storefront is read in French, and in German too.
  await page.goto(`/t/${slug}/languages`);
  const storefront = page.locator("form[data-shop-languages]");
  await storefront.getByLabel("Main language").selectOption("fr");
  await storefront.getByRole("checkbox", { name: "German" }).check();
  await storefront.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(page.locator("[data-languages-not-mailed]")).toHaveCount(0);

  // The mails follow, a moment later: French by default, German too.
  const languages = page.locator("[data-mail-languages]");
  await expect(async () => {
    await page.goto(`/t/${slug}/mail?tab=mails`);
    await expect(languages.getByLabel("Default language")).toHaveValue("fr", { timeout: 1_000 });
  }).toPass({ timeout: 15_000 });
  await expect(page.locator("[data-mail-follows-storefront]")).toContainText("your mails follow them");
  await expect(languages.getByRole("checkbox", { name: "German" })).toBeChecked();
  await expect(page.locator("[data-mail-not-mailed]")).toHaveCount(0);

  // A German reader is mailed in German, one whose language is unknown in
  // French, and an English one too: the shop is not read in English.
  const german = uniqueEmail("shopper");
  await askCode(german, "de");
  await mailTo(page.request, german, `Ihr Anmeldecode für ${name}`);
  const unknown = uniqueEmail("shopper");
  await askCode(unknown);
  await mailTo(page.request, unknown, `Votre code de connexion à ${name}`);
  const english = uniqueEmail("shopper");
  await askCode(english, "en");
  await mailTo(page.request, english, `Votre code de connexion à ${name}`);

  // The merchant saves a list of their own, without German: it stays, and
  // both pages say who is left out.
  await languages.getByRole("checkbox", { name: "German" }).uncheck();
  await languages.getByRole("button", { name: "Save languages" }).click();
  await expect(page.getByRole("status")).toContainText("your mails go out in these languages");
  await expect(page.locator("[data-mail-follows-storefront]")).toHaveCount(0);
  await expect(page.locator("[data-mail-not-mailed]")).toContainText("Shoppers who read German are mailed in French");
  const later = uniqueEmail("shopper");
  await askCode(later, "de");
  await mailTo(page.request, later, `Votre code de connexion à ${name}`);

  // Opening Dutch on the storefront no longer adds it to the mails.
  await page.goto(`/t/${slug}/languages`);
  await storefront.getByRole("checkbox", { name: "Dutch" }).check();
  await storefront.getByRole("button", { name: "Save the languages" }).click();
  await expect(page.getByRole("status")).toContainText("Languages saved");
  await expect(page.locator("[data-languages-not-mailed]")).toContainText(
    "Shoppers who read German or Dutch are mailed in French",
  );
  await page.goto(`/t/${slug}/mail?tab=mails`);
  await expect(languages.getByRole("checkbox", { name: "Dutch" })).not.toBeChecked();
});

test("a shop gives all its mails a logo, an accent colour and a footer", async ({ page }) => {
  const merchant = uniqueEmail("merchant");
  await registerWithEmail(page, merchant);
  const { name, slug } = uniqueTenant("Branded Shop");
  await createTenant(page, name);
  const askCode = await codeAsker(page, slug);

  await page.goto(`/t/${slug}/mail?tab=look`);
  const look = page.locator("[data-mail-branding]");
  await look.getByLabel("Logo").setInputFiles({ name: "logo.png", mimeType: "image/png", buffer: PNG });
  await look.getByLabel("Accent colour").fill("#C0FFEE");
  await look.getByLabel("Footer").fill(`${name} SARL\n12 rue des Lilas, Paris`);
  await look.getByRole("button", { name: "Save the look" }).click();
  await expect(page.getByRole("status")).toContainText("all your mails carry this look");
  const logo = page.locator("[data-mail-logo]");
  await expect(logo).toBeVisible();
  const src = (await logo.getAttribute("src")) ?? "";
  expect((await page.request.get(src)).status()).toBe(200);
  await expect(look.getByLabel("Accent colour")).toHaveValue("#c0ffee");

  // The editor's preview carries the look too.
  await page.goto(`/t/${slug}/mail?tab=mails`);
  await page.locator('[data-mail-template="shopper_code"]').getByRole("link", { name: "Sign-in code" }).click();
  await expect(page.frameLocator("iframe").getByText(`${name} SARL`)).toBeVisible();

  const first = uniqueEmail("shopper");
  await askCode(first);
  const branded = await mailTo(page.request, first, `Your sign-in code for ${name}`);
  expect(branded.html).toContain("color: #c0ffee;");
  expect(branded.html).toContain(`${name} SARL`);
  // The listing rendition, in a mail whose slashes are escaped.
  expect(branded.html).toMatch(/<img src="[^"]+(\/|&#x2f;)400(\/|&#x2f;)[0-9A-Z]{26}\.webp"/);

  await page.goto(`/t/${slug}/mail?tab=look`);
  await page.getByRole("button", { name: "Back to the plain look" }).click();
  await expect(page.getByRole("status")).toContainText("plain look");
  await expect(page.locator("[data-mail-logo]")).toHaveCount(0);

  const second = uniqueEmail("shopper");
  await askCode(second);
  const plain = await mailTo(page.request, second, `Your sign-in code for ${name}`);
  expect(plain.html).not.toContain("<img");
  expect(plain.html).not.toContain(`${name} SARL`);
});
