import { expect, test } from "@playwright/test";
import { registerWithEmail, uniqueEmail } from "./email";
import { ADMIN_STATE } from "./fixtures";
import { createTenant, fillIdentity, setLegalIdentity, uniqueTenant } from "./tenants";

// A company is who sells in law, behind one or more tenants: its SIREN is
// unique on the platform, each tenant of it numbers its invoices in a series
// of its own.

test("two shops sell as one company, each in its own series", async ({ page, browser }) => {
  await registerWithEmail(page, uniqueEmail("merchant"));
  const shop = uniqueTenant("Main Shop");
  const pro = uniqueTenant("Pro Shop");
  await createTenant(page, shop.name);
  await createTenant(page, pro.name);
  const company = await setLegalIdentity(page, shop.slug);
  await expect(page.locator("[data-series]")).toHaveAttribute("data-series", "");

  // The second shop links to the same company: the plain series is taken,
  // so it numbers under a code of its own.
  await expect(async () => {
    await page.goto(`/t/${pro.slug}/invoicing`);
    await expect(page.getByRole("button", { name: "Link" })).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 15_000 });
  await expect(page.locator("[data-invoicing]")).toHaveAttribute("data-invoicing", "none");
  await page.getByRole("button", { name: "Link" }).click();
  await expect(page).toHaveURL(/error=series_code_taken/);
  await page.getByLabel("Series code (blank for the company's first tenant)").fill("pro");
  await page.getByRole("button", { name: "Link" }).click();
  await expect(page.getByRole("status")).toContainText("Linked to the company.");
  const year = new Date().getUTCFullYear();
  await expect(page.locator("[data-series]")).toHaveText(`PRO-F${year}-000001…`);

  // The company's page lists both, with their codes.
  await page.goto(company.companyUrl);
  await expect(page.locator(`[data-company-tenant="${pro.slug}"] [data-series-code]`)).toHaveAttribute(
    "data-series-code",
    "PRO",
    { timeout: 15_000 },
  );
  await expect(page.locator(`[data-company-tenant="${shop.slug}"] [data-series-code]`)).toHaveAttribute(
    "data-series-code",
    "",
  );

  // Registered for the United Kingdom's VAT: the owner says so with the
  // number HMRC gave, which is checked.
  await expect(page.locator("[data-uk-vat]")).toHaveAttribute("data-uk-vat", "");
  await page.getByLabel("United Kingdom VAT number (blank when not registered)").fill("GB123456783");
  await page.getByRole("button", { name: "Record the United Kingdom VAT number" }).click();
  await expect(page).toHaveURL(/error=invalid_uk_vat_number/);
  await page.getByLabel("United Kingdom VAT number (blank when not registered)").fill("gb 123 4567 82");
  await page.getByRole("button", { name: "Record the United Kingdom VAT number" }).click();
  await expect(page.getByRole("status")).toContainText("United Kingdom VAT number saved.");
  await expect(page.locator("[data-uk-vat]")).toHaveAttribute("data-uk-vat", "GB123456782");

  // Registered with the EU's Import One-Stop Shop: the owner says so with
  // the number, which names the member that registered the company.
  await expect(page.locator("[data-ioss]")).toHaveAttribute("data-ioss", "");
  await page.getByLabel("IOSS number (blank when not registered)").fill("IM8261234567");
  await page.getByRole("button", { name: "Record the IOSS number" }).click();
  await expect(page).toHaveURL(/error=invalid_ioss_number/);
  await page.getByLabel("IOSS number (blank when not registered)").fill("im 250 123 4567");
  await page.getByRole("button", { name: "Record the IOSS number" }).click();
  await expect(page.getByRole("status")).toContainText("IOSS number recorded.");
  await expect(page.locator("[data-ioss]")).toHaveAttribute("data-ioss", "IM2501234567");
  // Its monthly return, with nothing sold yet, a month at a time.
  await page.locator("[data-ioss-return]").click();
  await expect(page).toHaveURL(/\/companies\/[^/]+\/ioss-return$/);
  await expect(page.getByRole("heading", { name: "IOSS return" })).toBeVisible();
  await expect(page.locator("[data-ioss-unregistered]")).toHaveCount(0);
  await expect(page.locator("[data-ioss-empty]")).toBeVisible();
  const month = await page.locator("[data-ioss-month]").getAttribute("data-ioss-month");
  await page.getByRole("link", { name: "Previous month" }).click();
  await expect(page.locator("[data-ioss-month]")).not.toHaveAttribute("data-ioss-month", month!);
  await page.getByRole("link", { name: /^Back to / }).click();
  await expect(page.locator("[data-uk-vat-effect]")).toContainText("135 £ or less carries the United Kingdom's VAT");

  // Its return to HMRC: three months at a time, nothing sold there yet.
  await page.locator("[data-uk-vat-return]").click();
  await expect(page.getByRole("heading", { name: "United Kingdom VAT return" })).toBeVisible();
  await expect(page.locator("[data-uk-vat-empty]")).toBeVisible();
  await expect(page.locator("[data-uk-vat-due]")).toHaveAttribute("data-uk-vat-due", "0");
  const now = new Date();
  const quarterEnd = Math.ceil((now.getUTCMonth() + 1) / 3) * 3;
  const ending = `${now.getUTCFullYear()}-${String(quarterEnd).padStart(2, "0")}`;
  await expect(page.locator("[data-uk-vat-period]")).toHaveAttribute("data-uk-vat-period", ending);
  // A company whose quarters end a month later moves the period by one.
  await page.getByRole("link", { name: "a month later" }).click();
  const later = new Date(Date.UTC(now.getUTCFullYear(), quarterEnd, 1));
  await expect(page.locator("[data-uk-vat-period]")).toHaveAttribute(
    "data-uk-vat-period",
    `${later.getUTCFullYear()}-${String(later.getUTCMonth() + 1).padStart(2, "0")}`,
  );
  await page.getByRole("link", { name: /^Back to / }).click();

  // Someone else typing the same SIREN is turned away, until an
  // administrator releases it.
  const other = await (await browser.newContext()).newPage();
  await registerWithEmail(other, uniqueEmail("squatter"));
  await other.goto("/companies/new");
  await fillIdentity(other, company);
  await other.getByRole("button", { name: "Register" }).click();
  await expect(other).toHaveURL(/error=siren_taken/);
  await expect(other.getByRole("alert").first()).toContainText("already registered");

  const admin = await (await browser.newContext({ storageState: ADMIN_STATE })).newPage();
  await admin.goto("/admin/companies");
  await expect(admin.locator(`[data-admin-company="${company.siren}"]`)).toBeVisible({ timeout: 15_000 });
  await admin.locator(`[data-admin-company="${company.siren}"]`).getByRole("button", { name: "Release the SIREN" }).click();
  await expect(admin.getByRole("status")).toContainText("SIREN released.");

  await other.goto("/companies/new");
  await fillIdentity(other, company);
  await other.getByRole("button", { name: "Register" }).click();
  await expect(other.locator("[data-company-siren]")).toHaveAttribute("data-company-siren", company.siren);
});

test("a company is its owners' only", async ({ page, browser }) => {
  await registerWithEmail(page, uniqueEmail("merchant"));
  const shop = uniqueTenant("Owned Shop");
  await createTenant(page, shop.name);
  const company = await setLegalIdentity(page, shop.slug);

  // A stranger gets nothing at its address.
  const stranger = await (await browser.newContext()).newPage();
  const strangerEmail = uniqueEmail("partner");
  await registerWithEmail(stranger, strangerEmail);
  expect((await stranger.goto(company.companyUrl))?.status()).toBe(404);

  // Once added as an owner, the page is theirs too.
  await page.goto(company.companyUrl);
  await page.getByLabel("E-mail of the new owner").fill(strangerEmail);
  await page.getByRole("button", { name: "Add owner" }).click();
  await expect(page.getByRole("status")).toContainText("Owner added.");
  expect((await stranger.goto(company.companyUrl))?.status()).toBe(200);
  await expect(stranger.locator("[data-company-siren]")).toHaveAttribute("data-company-siren", company.siren);
});
