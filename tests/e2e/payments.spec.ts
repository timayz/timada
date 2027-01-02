import { expect, test } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { addShippingMethod, connectStripe } from "./shop";
import { FakeStripe } from "./stripe";
import { createTenant, uniqueTenant } from "./tenants";

// What shoppers are offered (#1113): the payments page reads from Stripe
// which payment methods the shop's account has turned on, and says for each
// country the shop delivers to which of the methods shoppers there expect
// is missing. The path for opening a country reads the same: its payments
// step names what is missing, and holds by itself once nothing is.
// Against a stand-in for Stripe (stripe.ts), which lists the methods the
// test turns on as Stripe lists an account's default configuration.

test("a shop reads from Stripe which payment method a country expects is missing", async ({ page }) => {
  const stripe = new FakeStripe();
  await stripe.start();
  try {
    await registerWithEmail(page, uniqueEmail("methods"));
    const shop = uniqueTenant("Methods");
    await createTenant(page, shop.name);

    // Nothing to say of an account that is not connected.
    await page.goto(`/t/${shop.slug}/payments`);
    await expect(page.locator("[data-payment-offer]")).toHaveCount(0);

    // Connected, the account is read at once: a card alone, which is all
    // the shop's own country is known to expect.
    await connectStripe(page, shop.slug);
    const offer = page.locator("[data-payment-offer]");
    await expect(offer).toHaveAttribute("data-payment-offer", "read");
    await expect(offer.locator("[data-payment-methods]")).toHaveAttribute("data-payment-methods", "card");
    await expect(offer.locator("[data-payment-methods]")).toHaveText("cards");
    const home = offer.locator('[data-payment-country="FR"]');
    await expect(home).toHaveAttribute("data-payment-missing", "");
    await expect(home).toContainText("Nothing");

    // It opens in the Netherlands and in Italy: iDEAL is expected there
    // and not turned on; Italy also pays on delivery, which no account
    // turns on.
    await addShippingMethod(page, shop.slug, "Pakket", "6,90", "Netherlands (Kingdom of the) NL");
    await addShippingMethod(page, shop.slug, "Pacco", "7,90", "Italy IT");
    await page.goto(`/t/${shop.slug}/payments`);
    const dutch = offer.locator('[data-payment-country="NL"]');
    await expect(dutch).toContainText("cards, iDEAL");
    await expect(dutch).toHaveAttribute("data-payment-missing", "ideal");
    const italian = offer.locator('[data-payment-country="IT"]');
    await expect(italian).toHaveAttribute("data-payment-missing", "paypal scalapay");
    await expect(italian).toContainText("The checkout does not offer cash on delivery.");

    // The path for the Netherlands says what is missing, and waits for a
    // member's word.
    await page.goto(`/t/${shop.slug}/launch?country=NL`);
    const step = page.locator("[data-launch-step=country_payments]");
    await expect(step).toHaveAttribute("data-launch-state", "unchecked");
    await expect(step.locator("[data-launch-detail]")).toContainText(
      "expect iDEAL. iDEAL is not turned on in the shop's Stripe account",
    );

    // Turned on at Stripe and read again: nothing is missing, and the step
    // holds by itself.
    stripe.methods = ["card", "ideal"];
    await page.goto(`/t/${shop.slug}/payments`);
    await expect(dutch).toHaveAttribute("data-payment-missing", "ideal");
    await offer.getByRole("button", { name: "Read the account again" }).click();
    await expect(page.getByRole("status")).toContainText("Read from Stripe");
    await expect(offer.locator("[data-payment-methods]")).toHaveAttribute("data-payment-methods", "card ideal");
    await expect(offer.locator("[data-payment-methods]")).toHaveText("cards, iDEAL");
    await expect(dutch).toHaveAttribute("data-payment-missing", "");
    await page.goto(`/t/${shop.slug}/launch?country=NL`);
    await expect(step).toHaveAttribute("data-launch-state", "done");
    await expect(step.locator("[data-launch-detail]")).toContainText(
      "The shop's Stripe account has them turned on, as read on",
    );
    await expect(step.locator("[data-launch-detail]")).toContainText("iDEAL cannot hold a payment");
    await expect(step.getByRole("button")).toHaveCount(0);

    // A key that may not read them leaves what was read as it is, and
    // says so.
    stripe.methodsRefused = true;
    stripe.methods = ["card"];
    await page.goto(`/t/${shop.slug}/payments`);
    await offer.getByRole("button", { name: "Read the account again" }).click();
    await expect(page.getByRole("alert").first()).toContainText("Stripe did not say which payment methods");
    await expect(offer.locator("[data-payment-methods]")).toHaveAttribute("data-payment-methods", "card ideal");
  } finally {
    await stripe.stop();
  }
});
