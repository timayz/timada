import { expect, test, type Page } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { createTenant, uniqueTenant } from "./tenants";

// Pages that show a change without a reload (#834): the server says that
// something changed under a topic the page shows, `live.js` asks for the
// page again in the background and puts what differs in place. The other
// specs rely on it wherever they wait on a page without loading it again;
// this one checks what they do not: that the page was not loaded, that a
// form being filled is left alone, and that a page is told nothing of
// another shop or of another user.

/// Marks the page as it is loaded now: a load would take the mark away.
async function mark(page: Page) {
  await page.evaluate(() => {
    (window as unknown as { stayed: boolean }).stayed = true;
  });
}

async function stayed(page: Page) {
  return page.evaluate(() => (window as unknown as { stayed?: boolean }).stayed === true);
}

async function createDiscount(page: Page, slug: string, code: string) {
  await page.goto(`/t/${slug}/discounts`);
  await page.getByLabel("Code").fill(code);
  await page.getByLabel("Percentage or amount").fill("10");
  await page.getByRole("button", { name: "Create discount" }).click();
  await expect(page.getByRole("status")).toContainText("Discount created.");
}

test("a list shows what was made in another tab, without a load", async ({ page }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const { name, slug } = uniqueTenant("Live Shop");
  await createTenant(page, name);
  await page.goto(`/t/${slug}/discounts`);
  await expect(page.getByText("No discount yet.")).toBeVisible();
  await mark(page);

  const other = await page.context().newPage();
  await createDiscount(other, slug, "LIVE10");
  await expect(page.locator("[data-discount=LIVE10]")).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText("No discount yet.")).toHaveCount(0);
  expect(await stayed(page), "the list was put in place, the page not loaded").toBe(true);

  // A form being filled is left as it is: the new row waits until the
  // field is as the page gave it, and nothing typed is lost meanwhile.
  await page.getByLabel("Code").fill("HALF");
  await createDiscount(other, slug, "LIVE20");
  await expect(page.locator("[data-follows][data-follows-held]")).toHaveCount(1, { timeout: 15_000 });
  await expect(page.locator("[data-discount=LIVE20]")).toHaveCount(0);
  await expect(page.getByLabel("Code")).toHaveValue("HALF");
  await page.getByLabel("Code").fill("");
  await page.getByLabel("Code").blur();
  await expect(page.locator("[data-discount=LIVE20]")).toBeVisible();
  await expect(page.locator("[data-follows-held]")).toHaveCount(0);
  expect(await stayed(page)).toBe(true);
});

test("a page is told nothing of another shop", async ({ page, browser }) => {
  await registerWithEmail(page, uniqueEmail("owner"));
  const mine = uniqueTenant("Quiet Shop");
  await createTenant(page, mine.name);
  await page.goto(`/t/${mine.slug}/discounts`);
  await expect(page.getByText("No discount yet.")).toBeVisible();
  // What the page is told, as it comes.
  const told = await page.evaluateHandle((at) => {
    const heard: string[] = [];
    const source = new EventSource(`${at}?topics=discounts`);
    source.addEventListener("message", (event) => heard.push(event.data));
    return new Promise<string[]>((resolve) => source.addEventListener("open", () => resolve(heard), { once: true }));
  }, `/t/${mine.slug}/live`);
  // And what a page of no shop is told about the tenants: the user's own.
  const toldOfTenants = await page.evaluateHandle(() => {
    const heard: string[] = [];
    const source = new EventSource("/live?topics=tenancy");
    source.addEventListener("message", (event) => heard.push(event.data));
    return new Promise<string[]>((resolve) => source.addEventListener("open", () => resolve(heard), { once: true }));
  });

  // What is still on its way about this user's own tenant has come by
  // then: with several nodes, the one listened on hears it a moment late.
  await page.waitForTimeout(4000);
  const ownTenantNews = (await toldOfTenants.jsonValue()).length;

  const stranger = await (await browser.newContext()).newPage();
  await registerWithEmail(stranger, uniqueEmail("stranger"));
  const theirs = uniqueTenant("Loud Shop");
  await createTenant(stranger, theirs.name);
  await createDiscount(stranger, theirs.slug, "THEIRS");
  // The stranger's own list has it: the change went round.
  await expect(async () => {
    await stranger.goto(`/t/${theirs.slug}/discounts`);
    await expect(stranger.locator("[data-discount=THEIRS]")).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 15_000 });
  // Then one of this shop's, which the page is told of: whatever was to
  // come before it has come.
  const other = await page.context().newPage();
  await createDiscount(other, mine.slug, "MINE");
  await expect.poll(async () => (await told.jsonValue()).length, { timeout: 15_000 }).toBeGreaterThan(0);
  // Each says which kind of stream changed: `discounts/Discount`.
  expect((await told.jsonValue()).filter((topic) => !topic.startsWith("discounts/"))).toEqual([]);
  // The stranger made a tenant meanwhile: not this user's, so not told.
  expect(await toldOfTenants.jsonValue()).toHaveLength(ownTenantNews);
  await expect(page.locator("[data-discount=MINE]")).toBeVisible();
  await expect(page.locator("[data-discount=THEIRS]")).toHaveCount(0);

  // Not a member: the stranger cannot listen to this shop at all.
  const refused = await stranger.request.get(`/t/${mine.slug}/live?topics=discounts`);
  expect(refused.status()).toBe(403);
});
